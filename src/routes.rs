//! HTTP routes and handlers for sellers.
//!
//! The service has no authorisation of its own: the gateway in front of it must
//! make sure a caller only touches sellers of its own tenant. `POST /sellers` takes
//! the `tenant_id` in the body, `GET /sellers` can filter by it, and every other
//! endpoint addresses a seller by its globally unique `id`.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{FromRequest, FromRequestParts, State},
    http::StatusCode,
    routing::get,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    domain::{Address, Phone, Seller, SellerDetails, SellerName, TenantId},
    error::AppError,
    repo::SellerRepository,
};

/// Page size used when the client does not send `limit`.
const DEFAULT_PAGE_SIZE: u32 = 50;
/// Largest page size a client may request.
const MAX_PAGE_SIZE: u32 = 100;

/// Shared state handed to every handler.
///
/// Generic over the repository so tests can use the in-memory implementation.
/// Python comparison: like dependency injection of a repository object, but
/// resolved at compile time with no runtime dispatch.
pub struct AppState<R> {
    repo: Arc<R>,
}

impl<R> AppState<R> {
    /// Build the state from a repository.
    pub fn new(repo: Arc<R>) -> Self {
        Self { repo }
    }
}

// Written by hand because `#[derive(Clone)]` would wrongly require `R: Clone`;
// only the `Arc` is cloned, never the repository itself.
impl<R> Clone for AppState<R> {
    fn clone(&self) -> Self {
        Self {
            repo: Arc::clone(&self.repo),
        }
    }
}

/// `axum::Json`, but rejections become `AppError` so they get the JSON error body.
#[derive(FromRequest)]
#[from_request(via(axum::Json), rejection(AppError))]
pub struct AppJson<T>(pub T);

/// `axum::extract::Path` with `AppError` rejections (e.g. 400 for a non-UUID id).
#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(AppError))]
pub struct AppPath<T>(pub T);

/// `axum::extract::Query` with `AppError` rejections.
#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(AppError))]
pub struct AppQuery<T>(pub T);

/// Body of `POST /sellers`: the tenant plus the fields of `SellerDetails` at the top level.
///
/// The fields are listed here rather than `#[serde(flatten)]`-ing `SellerDetails`,
/// because flatten loses the field path in error messages and cannot deny unknown fields.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSellerRequest {
    tenant_id: TenantId,
    name: SellerName,
    phone: Phone,
    address: Address,
}

/// Query string of `GET /sellers`.
#[derive(Debug, Deserialize)]
pub struct ListSellersQuery {
    tenant_id: Option<TenantId>,
    after: Option<Uuid>,
    limit: Option<u32>,
}

/// Response of `GET /sellers`.
#[derive(Debug, Serialize)]
pub struct SellerPage {
    items: Vec<Seller>,
    /// Pass as `after` to fetch the next page; `null` on the last page.
    next_cursor: Option<Uuid>,
}

/// Build the API router.
///
/// `::<R>` ("turbofish") picks the concrete repository type for each generic handler.
pub fn router<R: SellerRepository>(state: AppState<R>) -> Router {
    Router::new()
        .route("/sellers", get(list_sellers::<R>).post(create_seller::<R>))
        .route(
            "/sellers/{id}",
            get(get_seller::<R>)
                .put(update_seller::<R>)
                .delete(delete_seller::<R>),
        )
        .with_state(state)
}

/// `POST /sellers`: create a seller.
async fn create_seller<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppJson(request): AppJson<CreateSellerRequest>,
) -> Result<(StatusCode, Json<Seller>), AppError> {
    // Fields are moved out of `request`, not cloned.
    let details = SellerDetails {
        name: request.name,
        phone: request.phone,
        address: request.address,
    };
    let seller = state.repo.create(request.tenant_id, &details).await?;
    Ok((StatusCode::CREATED, Json(seller)))
}

/// `GET /sellers`: list active sellers with keyset pagination, optionally of one tenant.
async fn list_sellers<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppQuery(query): AppQuery<ListSellersQuery>,
) -> Result<Json<SellerPage>, AppError> {
    let limit = query.limit.unwrap_or(DEFAULT_PAGE_SIZE);
    if !(1..=MAX_PAGE_SIZE).contains(&limit) {
        return Err(AppError::Validation(format!(
            "limit must be between 1 and {MAX_PAGE_SIZE}"
        )));
    }
    // Fetch one extra row: if it comes back, another page exists. That avoids a COUNT query.
    let mut items = state
        .repo
        .list(query.tenant_id, query.after, limit + 1)
        .await?;
    let next_cursor = if items.len() > limit as usize {
        items.truncate(limit as usize);
        items.last().map(|seller| seller.id)
    } else {
        None
    };
    Ok(Json(SellerPage { items, next_cursor }))
}

/// `GET /sellers/{id}`: one seller's information.
async fn get_seller<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<Seller>, AppError> {
    state
        .repo
        .find(id)
        .await?
        .map(Json)
        .ok_or(AppError::NotFound)
}

/// `PUT /sellers/{id}`: replace every editable field. `tenant_id` cannot change.
async fn update_seller<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppPath(id): AppPath<Uuid>,
    AppJson(details): AppJson<SellerDetails>,
) -> Result<Json<Seller>, AppError> {
    state
        .repo
        .update(id, &details)
        .await?
        .map(Json)
        .ok_or(AppError::NotFound)
}

/// `DELETE /sellers/{id}`: soft delete.
async fn delete_seller<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    if state.repo.soft_delete(id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Method, Request, header},
    };
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;
    use crate::repo::memory::InMemoryRepo;

    /// Tenant the test helpers create sellers in.
    const TENANT: &str = "0193b3a4-7c00-7000-8000-000000000001";
    /// A second tenant, for per-tenant uniqueness and filtering tests.
    const OTHER_TENANT: &str = "0193b3a4-7c00-7000-8000-000000000002";
    /// A valid id that no seller has.
    const MISSING_ID: &str = "0193b3a4-7c00-7000-8000-0000000000ff";

    fn app() -> Router {
        router(AppState::new(Arc::new(InMemoryRepo::default())))
    }

    /// Run one request and return the status and JSON body (`Null` if empty).
    async fn send(
        app: &Router,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let builder = Request::builder().method(method).uri(uri);
        let request = match body {
            Some(json) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json.to_string())),
            None => builder.body(Body::empty()),
        }
        .expect("valid request");
        let response = app
            .clone()
            .oneshot(request)
            .await
            .expect("router is infallible");
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body is readable")
            .to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("body is JSON")
        };
        (status, body)
    }

    /// Editable fields of a valid seller called `name`.
    fn details(name: &str) -> Value {
        json!({
            "name": name,
            "phone": "+66 81-234-5678",
            "address": {
                "address_line": "99/1 Sukhumvit Rd",
                "sub_district": "Khlong Toei Nuea",
                "district": "Watthana",
                "province": "Bangkok",
                "postal_code": "10110"
            }
        })
    }

    /// Body of `POST /sellers` for a valid seller called `name` in `tenant_id`.
    fn create_body(tenant_id: &str, name: &str) -> Value {
        let mut body = details(name);
        body["tenant_id"] = json!(tenant_id);
        body
    }

    async fn create_in(app: &Router, tenant_id: &str, name: &str) -> (StatusCode, Value) {
        send(
            app,
            Method::POST,
            "/sellers",
            Some(create_body(tenant_id, name)),
        )
        .await
    }

    /// Create a valid seller in `TENANT` and return its id.
    async fn create(app: &Router, name: &str) -> String {
        let (status, body) = create_in(app, TENANT, name).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().expect("id is a string").to_owned()
    }

    fn ids(page: &Value) -> Vec<&str> {
        page["items"]
            .as_array()
            .expect("items is an array")
            .iter()
            .map(|seller| seller["id"].as_str().expect("id is a string"))
            .collect()
    }

    #[tokio::test]
    async fn create_then_get_returns_the_seller() {
        let app = app();
        let (status, created) = create_in(&app, TENANT, " ร้านสมชาย ").await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["tenant_id"], TENANT);
        assert_eq!(created["name"], "ร้านสมชาย");
        assert_eq!(created["phone"], "+66 81-234-5678");
        assert_eq!(created["address"]["province"], "Bangkok");
        assert_eq!(created["address"]["country"], "TH");
        assert!(created.get("deleted_at").is_none());

        let id = created["id"].as_str().expect("id is a string");
        let (status, fetched) = send(&app, Method::GET, &format!("/sellers/{id}"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(fetched, created);
    }

    #[tokio::test]
    async fn names_are_unique_per_tenant_ignoring_case() {
        let app = app();
        create(&app, "Shop").await;
        let (status, body) = create_in(&app, TENANT, "SHOP").await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "seller name already taken");
        let (status, _) = create_in(&app, OTHER_TENANT, "Shop").await;
        assert_eq!(status, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn invalid_create_bodies_are_rejected() {
        let app = app();
        let blank_name = create_body(TENANT, "   ");
        let mut bad_phone = create_body(TENANT, "Shop");
        bad_phone["phone"] = json!("call me");
        let mut bad_country = create_body(TENANT, "Shop");
        bad_country["address"]["country"] = json!("THA");
        let mut missing_tenant = create_body(TENANT, "Shop");
        missing_tenant
            .as_object_mut()
            .expect("body is an object")
            .remove("tenant_id");
        let mut bad_tenant = create_body(TENANT, "Shop");
        bad_tenant["tenant_id"] = json!("not-a-uuid");
        let mut unknown_field = create_body(TENANT, "Shop");
        unknown_field["email"] = json!("shop@example.com");
        for body in [
            blank_name,
            bad_phone,
            bad_country,
            missing_tenant,
            bad_tenant,
            unknown_field,
        ] {
            let (status, error) = send(&app, Method::POST, "/sellers", Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{error}");
            assert!(error["error"].is_string());
        }
        let (status, page) = send(&app, Method::GET, "/sellers", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(ids(&page).is_empty());
    }

    #[tokio::test]
    async fn validation_errors_name_the_field() {
        let app = app();
        let mut body = create_body(TENANT, "Shop");
        body["address"]["province"] = json!(" ");
        let (_, error) = send(&app, Method::POST, "/sellers", Some(body)).await;
        let message = error["error"].as_str().expect("error is a string");
        assert!(message.contains("province"), "{message}");
    }

    #[tokio::test]
    async fn list_paginates_and_filters_by_tenant() {
        let app = app();
        let mut expected = Vec::new();
        for name in ["a", "b", "c"] {
            expected.push(create(&app, name).await);
        }
        create_in(&app, OTHER_TENANT, "other").await;

        let uri = format!("/sellers?tenant_id={TENANT}&limit=2");
        let (status, first) = send(&app, Method::GET, &uri, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ids(&first), [expected[0].as_str(), expected[1].as_str()]);
        let cursor = first["next_cursor"].as_str().expect("more pages");

        let uri = format!("/sellers?tenant_id={TENANT}&limit=2&after={cursor}");
        let (_, second) = send(&app, Method::GET, &uri, None).await;
        assert_eq!(ids(&second), [expected[2].as_str()]);
        assert!(second["next_cursor"].is_null());

        let (_, all) = send(&app, Method::GET, "/sellers", None).await;
        assert_eq!(ids(&all).len(), 4);
    }

    #[tokio::test]
    async fn bad_list_queries_are_rejected() {
        let app = app();
        for uri in ["/sellers?limit=0", "/sellers?limit=101"] {
            let (status, _) = send(&app, Method::GET, uri, None).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        }
        for uri in [
            "/sellers?limit=-1",
            "/sellers?tenant_id=x",
            "/sellers?after=x",
        ] {
            let (status, _) = send(&app, Method::GET, uri, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        }
    }

    #[tokio::test]
    async fn update_replaces_details_but_keeps_tenant() {
        let app = app();
        let (_, created) = create_in(&app, TENANT, "Old").await;
        let id = created["id"].as_str().expect("id is a string");
        let mut new_details = details("New");
        new_details["phone"] = json!("021234567");
        new_details["address"]["country"] = json!("jp");

        let uri = format!("/sellers/{id}");
        let (status, updated) = send(&app, Method::PUT, &uri, Some(new_details)).await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["name"], "New");
        assert_eq!(updated["phone"], "021234567");
        assert_eq!(updated["address"]["country"], "JP");
        assert_eq!(updated["tenant_id"], TENANT);
        assert_eq!(updated["created_at"], created["created_at"]);
        assert_ne!(updated["updated_at"], created["updated_at"]);

        let (_, fetched) = send(&app, Method::GET, &uri, None).await;
        assert_eq!(fetched, updated);
    }

    #[tokio::test]
    async fn update_rejects_tenant_change_and_taken_name() {
        let app = app();
        create(&app, "Taken").await;
        let id = create(&app, "Mine").await;
        let uri = format!("/sellers/{id}");

        let (status, _) = send(
            &app,
            Method::PUT,
            &uri,
            Some(create_body(OTHER_TENANT, "Mine")),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let (status, _) = send(&app, Method::PUT, &uri, Some(details("taken"))).await;
        assert_eq!(status, StatusCode::CONFLICT);

        // Keeping its own name (in another case) is not a conflict.
        let (status, _) = send(&app, Method::PUT, &uri, Some(details("MINE"))).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn delete_hides_the_seller_and_frees_its_name() {
        let app = app();
        let id = create(&app, "Shop").await;
        let uri = format!("/sellers/{id}");

        let (status, body) = send(&app, Method::DELETE, &uri, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(body.is_null());

        assert_eq!(
            send(&app, Method::GET, &uri, None).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            send(&app, Method::PUT, &uri, Some(details("Shop"))).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            send(&app, Method::DELETE, &uri, None).await.0,
            StatusCode::NOT_FOUND
        );
        let (_, page) = send(&app, Method::GET, "/sellers", None).await;
        assert!(ids(&page).is_empty());

        create(&app, "Shop").await;
    }

    #[tokio::test]
    async fn unknown_or_malformed_ids_are_rejected() {
        let app = app();
        let missing = format!("/sellers/{MISSING_ID}");
        let (status, body) = send(&app, Method::GET, &missing, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"], "resource not found");
        assert_eq!(
            send(&app, Method::PUT, &missing, Some(details("x")))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            send(&app, Method::DELETE, &missing, None).await.0,
            StatusCode::NOT_FOUND
        );

        let (status, body) = send(&app, Method::GET, "/sellers/not-a-uuid", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["error"].is_string());
    }
}
