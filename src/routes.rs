//! HTTP routes and handlers for sellers, their users and their SKUs.
//!
//! The service has no authorisation of its own: the gateway in front of it must
//! make sure a caller only touches sellers of its own tenant. `POST /sellers` takes
//! the `tenant_id` in the body, `GET /sellers` can filter by it, and every other
//! endpoint addresses a seller by its globally unique `id`. The gateway must also keep
//! a seller from getting another tenant's users: `user_id` is stored without a lookup.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{FromRequest, FromRequestParts, Request, State},
    http::StatusCode,
    routing::{delete, get, put},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::{
    domain::{
        Address, Phone, Seller, SellerDetails, SellerName, SellerSku, SellerUser, Sku, SkuUpdate,
        TenantId, UserId,
    },
    error::AppError,
    json_object::{self, ObjectOrArray},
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

/// `axum::Json`, but the body must be a JSON object, and rejections become `AppError` so they
/// get the JSON error body.
pub struct AppJson<T>(pub T);

// Written by hand because `#[derive(FromRequest)]` cannot reject a body after it is parsed.
impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for AppJson<T> {
    type Rejection = AppError;

    /// Read the body as a `T`.
    ///
    /// # Errors
    ///
    /// Returns `AppError::Json` if axum rejects the body, and `AppError::Validation` if the
    /// body is a JSON array.
    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::from_request(request, state).await?.0 {
            ObjectOrArray::Object(value) => Ok(Self(value)),
            ObjectOrArray::Array => Err(AppError::Validation(
                "the body must be a JSON object, not an array".to_owned(),
            )),
        }
    }
}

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
    #[serde(deserialize_with = "json_object::deserialize")]
    address: Address,
}

/// Query string of `GET /sellers`.
#[derive(Debug, Deserialize)]
pub struct ListSellersQuery {
    tenant_id: Option<TenantId>,
    after: Option<Uuid>,
    limit: Option<u32>,
}

/// Body of `POST /sellers/{id}/users`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddUserRequest {
    user_id: UserId,
}

/// Query string of the lists under one seller: `GET /sellers/{id}/users` and `.../skus`.
#[derive(Debug, Deserialize)]
pub struct PageQuery {
    after: Option<Uuid>,
    limit: Option<u32>,
}

/// One page of a list endpoint.
#[derive(Debug, Serialize)]
pub struct Page<T> {
    items: Vec<T>,
    /// Pass as `after` to fetch the next page; `null` on the last page.
    next_cursor: Option<Uuid>,
}

/// A validated `limit`: the number of items on a page, `1..=MAX_PAGE_SIZE`.
#[derive(Debug, Clone, Copy)]
struct PageSize(u32);

impl PageSize {
    /// Validate the client's `limit`, or use the default if there is none.
    ///
    /// # Errors
    ///
    /// Returns `AppError::Validation` if `limit` is out of range.
    fn new(limit: Option<u32>) -> Result<Self, AppError> {
        let limit = limit.unwrap_or(DEFAULT_PAGE_SIZE);
        if (1..=MAX_PAGE_SIZE).contains(&limit) {
            Ok(Self(limit))
        } else {
            Err(AppError::Validation(format!(
                "limit must be between 1 and {MAX_PAGE_SIZE}"
            )))
        }
    }

    /// Rows to fetch: one more than the page holds. If the extra row comes back,
    /// another page exists. That avoids a COUNT query.
    fn fetch_limit(self) -> u32 {
        self.0 + 1
    }

    /// Build the page from the rows fetched with `fetch_limit`.
    ///
    /// `cursor` returns the id that the list is ordered by.
    fn page<T>(self, mut items: Vec<T>, cursor: impl Fn(&T) -> Uuid) -> Page<T> {
        let size = self.0 as usize;
        let next_cursor = if items.len() > size {
            items.truncate(size);
            items.last().map(cursor)
        } else {
            None
        };
        Page { items, next_cursor }
    }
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
        .route(
            "/sellers/{id}/users",
            get(list_users::<R>).post(add_user::<R>),
        )
        .route("/sellers/{id}/users/{user_id}", delete(remove_user::<R>))
        .route("/sellers/{id}/skus", get(list_skus::<R>).post(add_sku::<R>))
        .route(
            "/sellers/{id}/skus/{sku_id}",
            put(update_sku::<R>).delete(delete_sku::<R>),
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
) -> Result<Json<Page<Seller>>, AppError> {
    let size = PageSize::new(query.limit)?;
    let sellers = state
        .repo
        .list(query.tenant_id, query.after, size.fetch_limit())
        .await?;
    Ok(Json(size.page(sellers, |seller| seller.id)))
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

/// `GET /sellers/{id}/users`: list a seller's users with keyset pagination.
async fn list_users<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppPath(seller_id): AppPath<Uuid>,
    AppQuery(query): AppQuery<PageQuery>,
) -> Result<Json<Page<SellerUser>>, AppError> {
    let size = PageSize::new(query.limit)?;
    let users = state
        .repo
        .list_users(seller_id, query.after, size.fetch_limit())
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(size.page(users, |user| user.user_id.as_uuid())))
}

/// `POST /sellers/{id}/users`: add a user to a seller.
async fn add_user<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppPath(seller_id): AppPath<Uuid>,
    AppJson(request): AppJson<AddUserRequest>,
) -> Result<(StatusCode, Json<SellerUser>), AppError> {
    let user = state
        .repo
        .add_user(seller_id, request.user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok((StatusCode::CREATED, Json(user)))
}

/// `DELETE /sellers/{id}/users/{user_id}`: remove a user from a seller.
async fn remove_user<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppPath((seller_id, user_id)): AppPath<(Uuid, UserId)>,
) -> Result<StatusCode, AppError> {
    if state.repo.remove_user(seller_id, user_id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

/// `GET /sellers/{id}/skus`: list a seller's SKUs with keyset pagination.
async fn list_skus<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppPath(seller_id): AppPath<Uuid>,
    AppQuery(query): AppQuery<PageQuery>,
) -> Result<Json<Page<SellerSku>>, AppError> {
    let size = PageSize::new(query.limit)?;
    let skus = state
        .repo
        .list_skus(seller_id, query.after, size.fetch_limit())
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(size.page(skus, |sku| sku.id)))
}

/// `POST /sellers/{id}/skus`: add a SKU to a seller.
async fn add_sku<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppPath(seller_id): AppPath<Uuid>,
    AppJson(sku): AppJson<Sku>,
) -> Result<(StatusCode, Json<SellerSku>), AppError> {
    let sku = state
        .repo
        .add_sku(seller_id, &sku)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok((StatusCode::CREATED, Json(sku)))
}

/// `PUT /sellers/{id}/skus/{sku_id}`: replace the price and detail of a SKU.
async fn update_sku<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppPath((seller_id, sku_id)): AppPath<(Uuid, Uuid)>,
    AppJson(update): AppJson<SkuUpdate>,
) -> Result<Json<SellerSku>, AppError> {
    state
        .repo
        .update_sku(seller_id, sku_id, &update)
        .await?
        .map(Json)
        .ok_or(AppError::NotFound)
}

/// `DELETE /sellers/{id}/skus/{sku_id}`: soft delete.
async fn delete_sku<R: SellerRepository>(
    State(state): State<AppState<R>>,
    AppPath((seller_id, sku_id)): AppPath<(Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    if state.repo.soft_delete_sku(seller_id, sku_id).await? {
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
    /// User ids in ascending order.
    const USERS: [&str; 3] = [
        "0193b3a4-7c00-7000-8000-00000000000a",
        "0193b3a4-7c00-7000-8000-00000000000b",
        "0193b3a4-7c00-7000-8000-00000000000c",
    ];
    /// The all-zero UUID, which is not a valid user id.
    const NIL_ID: &str = "00000000-0000-0000-0000-000000000000";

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
        send_text(app, method, uri, body.map(|json| json.to_string())).await
    }

    /// `send` with the body as raw text, which need not be valid JSON.
    async fn send_text(
        app: &Router,
        method: Method,
        uri: &str,
        body: Option<String>,
    ) -> (StatusCode, Value) {
        let builder = Request::builder().method(method).uri(uri);
        let request = match body {
            Some(text) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(text)),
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
            .map(|item| item["id"].as_str().expect("id is a string"))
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

    async fn add_user_to(app: &Router, seller_id: &str, user_id: &str) -> (StatusCode, Value) {
        send(
            app,
            Method::POST,
            &format!("/sellers/{seller_id}/users"),
            Some(json!({ "user_id": user_id })),
        )
        .await
    }

    async fn remove_user_from(app: &Router, seller_id: &str, user_id: &str) -> StatusCode {
        let uri = format!("/sellers/{seller_id}/users/{user_id}");
        send(app, Method::DELETE, &uri, None).await.0
    }

    /// `GET /sellers/{seller_id}/users{query}`, which must answer 200.
    async fn users_page(app: &Router, seller_id: &str, query: &str) -> Value {
        let uri = format!("/sellers/{seller_id}/users{query}");
        let (status, page) = send(app, Method::GET, &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        page
    }

    fn user_ids(page: &Value) -> Vec<&str> {
        page["items"]
            .as_array()
            .expect("items is an array")
            .iter()
            .map(|user| user["user_id"].as_str().expect("user_id is a string"))
            .collect()
    }

    #[tokio::test]
    async fn added_user_is_listed() {
        let app = app();
        let seller = create(&app, "Shop").await;
        assert_eq!(
            users_page(&app, &seller, "").await,
            json!({ "items": [], "next_cursor": null })
        );

        let (status, added) = add_user_to(&app, &seller, USERS[0]).await;
        assert_eq!(status, StatusCode::CREATED, "{added}");
        assert_eq!(added["user_id"], USERS[0]);
        assert!(added["created_at"].is_string());
        assert_eq!(added.as_object().expect("body is an object").len(), 2);

        assert_eq!(
            users_page(&app, &seller, "").await,
            json!({ "items": [added], "next_cursor": null })
        );
    }

    #[tokio::test]
    async fn a_user_is_in_a_seller_once_but_may_be_in_many_sellers() {
        let app = app();
        let first = create(&app, "First").await;
        let second = create(&app, "Second").await;
        add_user_to(&app, &first, USERS[0]).await;

        let (status, body) = add_user_to(&app, &first, USERS[0]).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "user already in seller");
        assert_eq!(user_ids(&users_page(&app, &first, "").await), [USERS[0]]);

        let (status, _) = add_user_to(&app, &second, USERS[0]).await;
        assert_eq!(status, StatusCode::CREATED);
        add_user_to(&app, &second, USERS[1]).await;
        assert_eq!(user_ids(&users_page(&app, &first, "").await), [USERS[0]]);

        // Removing the user from one seller leaves the other seller's row.
        assert_eq!(
            remove_user_from(&app, &first, USERS[0]).await,
            StatusCode::NO_CONTENT
        );
        assert!(user_ids(&users_page(&app, &first, "").await).is_empty());
        assert_eq!(
            user_ids(&users_page(&app, &second, "").await),
            [USERS[0], USERS[1]]
        );
    }

    #[tokio::test]
    async fn removed_user_can_be_added_again() {
        let app = app();
        let seller = create(&app, "Shop").await;
        add_user_to(&app, &seller, USERS[0]).await;
        assert_eq!(
            remove_user_from(&app, &seller, USERS[0]).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            remove_user_from(&app, &seller, USERS[0]).await,
            StatusCode::NOT_FOUND
        );

        let (status, _) = add_user_to(&app, &seller, USERS[0]).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(user_ids(&users_page(&app, &seller, "").await), [USERS[0]]);
    }

    #[tokio::test]
    async fn user_list_pages_in_user_id_order() {
        let app = app();
        let seller = create(&app, "Shop").await;
        for user in USERS.iter().rev() {
            add_user_to(&app, &seller, user).await;
        }

        let first = users_page(&app, &seller, "?limit=2").await;
        assert_eq!(user_ids(&first), USERS[..2]);
        assert_eq!(first["next_cursor"], USERS[1]);

        let query = format!("?limit=2&after={}", USERS[1]);
        let second = users_page(&app, &seller, &query).await;
        assert_eq!(user_ids(&second), USERS[2..]);
        assert!(second["next_cursor"].is_null());

        // A page that is exactly full is still the last one.
        let full = users_page(&app, &seller, "?limit=3").await;
        assert_eq!(user_ids(&full), USERS);
        assert!(full["next_cursor"].is_null());

        // Past the last user the seller still exists, so the page is empty, not a 404.
        let past_end = users_page(&app, &seller, &format!("?after={}", USERS[2])).await;
        assert!(user_ids(&past_end).is_empty());
    }

    #[tokio::test]
    async fn user_list_limit_defaults_to_50_and_allows_100() {
        let app = app();
        let seller = create(&app, "Shop").await;
        for number in 1..=101_u128 {
            add_user_to(&app, &seller, &Uuid::from_u128(number).to_string()).await;
        }
        for (query, expected) in [("", 50), ("?limit=100", 100)] {
            let page = users_page(&app, &seller, query).await;
            assert_eq!(user_ids(&page).len(), expected, "{query}");
            assert!(page["next_cursor"].is_string(), "{query}");
        }
    }

    #[tokio::test]
    async fn invalid_user_requests_are_rejected() {
        let app = app();
        let seller = create(&app, "Shop").await;
        let users = format!("/sellers/{seller}/users");
        for body in [
            json!({}),
            json!({ "user_id": null }),
            json!({ "user_id": "not-a-uuid" }),
            json!({ "user_id": NIL_ID }),
            json!({ "user_id": USERS[0], "role": "admin" }),
        ] {
            let (status, error) = send(&app, Method::POST, &users, Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{error}");
            assert!(error["error"].is_string());
        }
        assert!(user_ids(&users_page(&app, &seller, "").await).is_empty());

        for (query, expected) in [
            ("limit=0", StatusCode::UNPROCESSABLE_ENTITY),
            ("limit=101", StatusCode::UNPROCESSABLE_ENTITY),
            ("limit=-1", StatusCode::BAD_REQUEST),
            ("after=x", StatusCode::BAD_REQUEST),
        ] {
            let (status, _) = send(&app, Method::GET, &format!("{users}?{query}"), None).await;
            assert_eq!(status, expected, "{query}");
        }

        let (status, _) = send(&app, Method::GET, "/sellers/not-a-uuid/users", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            add_user_to(&app, "not-a-uuid", USERS[0]).await.0,
            StatusCode::BAD_REQUEST
        );
        for (seller_id, user_id) in [
            ("not-a-uuid", USERS[0]),
            (seller.as_str(), "not-a-uuid"),
            (seller.as_str(), NIL_ID),
        ] {
            assert_eq!(
                remove_user_from(&app, seller_id, user_id).await,
                StatusCode::BAD_REQUEST,
                "{seller_id} {user_id}"
            );
        }
    }

    #[tokio::test]
    async fn users_of_a_missing_or_deleted_seller_are_not_found() {
        let app = app();
        let deleted = create(&app, "Shop").await;
        add_user_to(&app, &deleted, USERS[0]).await;
        let (status, _) = send(&app, Method::DELETE, &format!("/sellers/{deleted}"), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        for seller in [MISSING_ID, deleted.as_str()] {
            let uri = format!("/sellers/{seller}/users");
            let (status, body) = send(&app, Method::GET, &uri, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{seller}");
            assert_eq!(body["error"], "resource not found");
            // USERS[0] is still stored for the deleted seller: a 404, not a 409.
            for user in [USERS[0], USERS[1]] {
                assert_eq!(
                    add_user_to(&app, seller, user).await.0,
                    StatusCode::NOT_FOUND,
                    "{seller} {user}"
                );
            }
            assert_eq!(
                remove_user_from(&app, seller, USERS[0]).await,
                StatusCode::NOT_FOUND,
                "{seller}"
            );
        }
    }

    async fn add_sku_to(
        app: &Router,
        seller_id: &str,
        sku_name: &str,
        uom: &str,
    ) -> (StatusCode, Value) {
        send(
            app,
            Method::POST,
            &format!("/sellers/{seller_id}/skus"),
            Some(json!({ "sku_name": sku_name, "uom": uom, "price": 1500 })),
        )
        .await
    }

    /// Add a valid SKU, which must answer 201, and return its id.
    async fn new_sku(app: &Router, seller_id: &str, sku_name: &str, uom: &str) -> String {
        let (status, body) = add_sku_to(app, seller_id, sku_name, uom).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().expect("id is a string").to_owned()
    }

    async fn edit_sku(
        app: &Router,
        seller_id: &str,
        sku_id: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let uri = format!("/sellers/{seller_id}/skus/{sku_id}");
        send(app, Method::PUT, &uri, Some(body)).await
    }

    async fn remove_sku(app: &Router, seller_id: &str, sku_id: &str) -> StatusCode {
        let uri = format!("/sellers/{seller_id}/skus/{sku_id}");
        send(app, Method::DELETE, &uri, None).await.0
    }

    /// `GET /sellers/{seller_id}/skus{query}`, which must answer 200.
    async fn skus_page(app: &Router, seller_id: &str, query: &str) -> Value {
        let uri = format!("/sellers/{seller_id}/skus{query}");
        let (status, page) = send(app, Method::GET, &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        page
    }

    /// Everything the API shows: all sellers, and the users and SKUs of `seller_id`.
    async fn stored(app: &Router, seller_id: &str) -> Value {
        let (_, sellers) = send(app, Method::GET, "/sellers", None).await;
        json!({
            "sellers": sellers["items"],
            "users": users_page(app, seller_id, "").await["items"],
            "skus": skus_page(app, seller_id, "").await["items"],
        })
    }

    #[tokio::test]
    async fn added_sku_is_listed() {
        let app = app();
        let seller = create(&app, "Shop").await;
        assert_eq!(
            skus_page(&app, &seller, "").await,
            json!({ "items": [], "next_cursor": null })
        );

        let (status, added) = add_sku_to(&app, &seller, " โคล่า ", "EA").await;
        assert_eq!(status, StatusCode::CREATED, "{added}");
        // The whole body, so that no other column can leak into it.
        assert_eq!(
            added,
            json!({
                "id": added["id"], "sku_name": "โคล่า", "uom": "EA", "price": 1500,
                "detail": null, "created_at": added["created_at"],
                "updated_at": added["created_at"]
            })
        );
        assert_eq!(
            skus_page(&app, &seller, "").await,
            json!({ "items": [added], "next_cursor": null })
        );
    }

    #[tokio::test]
    async fn skus_are_unique_per_seller_name_and_uom_ignoring_case() {
        let app = app();
        let first = create(&app, "First").await;
        let second = create(&app, "Second").await;
        let each = new_sku(&app, &first, "Cola", "EA").await;

        let (status, body) = add_sku_to(&app, &first, "COLA", "EA").await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "sku already in seller");

        let case = new_sku(&app, &first, "Cola", "CS").await;
        let other = new_sku(&app, &second, "Cola", "EA").await;
        assert_eq!(ids(&skus_page(&app, &first, "").await), [each, case]);
        assert_eq!(ids(&skus_page(&app, &second, "").await), [other]);
    }

    #[tokio::test]
    async fn edit_changes_only_price_and_detail() {
        let app = app();
        let seller = create(&app, "Shop").await;
        let (_, added) = add_sku_to(&app, &seller, "Cola", "EA").await;
        let id = added["id"].as_str().expect("id is a string");

        let (status, edited) =
            edit_sku(&app, &seller, id, json!({ "price": 0, "detail": "cold" })).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        assert_ne!(edited["updated_at"], added["updated_at"]);
        let mut expected = added.clone();
        expected["price"] = json!(0);
        expected["detail"] = json!("cold");
        expected["updated_at"] = edited["updated_at"].clone();
        assert_eq!(edited, expected);

        for body in [
            json!({ "price": 1 }),
            json!({ "detail": "x" }),
            json!({ "price": -1, "detail": null }),
            json!({ "price": 1, "detail": " " }),
            json!({ "price": 1, "detail": null, "sku_name": "Pepsi" }),
            json!({ "price": 1, "detail": null, "uom": "CS" }),
        ] {
            let (status, error) = edit_sku(&app, &seller, id, body.clone()).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body} {error}");
        }
        assert_eq!(skus_page(&app, &seller, "").await["items"], json!([edited]));

        let (_, cleared) = edit_sku(&app, &seller, id, json!({ "price": 0, "detail": null })).await;
        assert!(cleared["detail"].is_null());
    }

    #[tokio::test]
    async fn deleted_sku_is_hidden_and_can_be_added_again() {
        let app = app();
        let seller = create(&app, "Shop").await;
        let old = new_sku(&app, &seller, "Cola", "EA").await;
        assert_eq!(
            remove_sku(&app, &seller, &old).await,
            StatusCode::NO_CONTENT
        );
        assert!(ids(&skus_page(&app, &seller, "").await).is_empty());

        let new = new_sku(&app, &seller, "Cola", "EA").await;
        assert_ne!(new, old);
        // The old id stays gone after the SKU is back.
        assert_eq!(remove_sku(&app, &seller, &old).await, StatusCode::NOT_FOUND);
        let edit = json!({ "price": 1, "detail": null });
        assert_eq!(
            edit_sku(&app, &seller, &old, edit).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(ids(&skus_page(&app, &seller, "").await), [new]);
    }

    #[tokio::test]
    async fn a_sku_is_not_found_through_another_seller() {
        let app = app();
        let owner = create(&app, "Owner").await;
        let other = create(&app, "Other").await;
        let sku = new_sku(&app, &owner, "Cola", "EA").await;
        let before = skus_page(&app, &owner, "").await;

        let edit = json!({ "price": 1, "detail": null });
        assert_eq!(
            edit_sku(&app, &other, &sku, edit).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(remove_sku(&app, &other, &sku).await, StatusCode::NOT_FOUND);
        assert_eq!(skus_page(&app, &owner, "").await, before);
    }

    #[tokio::test]
    async fn sku_list_pages_in_id_order_and_skips_deleted() {
        let app = app();
        let seller = create(&app, "Shop").await;
        let mut skus = Vec::with_capacity(4);
        for name in ["a", "b", "c", "d"] {
            skus.push(new_sku(&app, &seller, name, "EA").await);
        }
        remove_sku(&app, &seller, &skus.remove(1)).await;

        let first = skus_page(&app, &seller, "?limit=2").await;
        assert_eq!(ids(&first), skus[..2]);
        assert_eq!(first["next_cursor"], skus[1]);

        let second = skus_page(&app, &seller, &format!("?limit=2&after={}", skus[1])).await;
        assert_eq!(ids(&second), skus[2..]);
        assert!(second["next_cursor"].is_null());

        // Past the last SKU the seller still exists, so the page is empty, not a 404.
        let past_end = skus_page(&app, &seller, &format!("?after={}", skus[2])).await;
        assert!(ids(&past_end).is_empty());
    }

    #[tokio::test]
    async fn invalid_sku_requests_are_rejected() {
        let app = app();
        let seller = create(&app, "Shop").await;
        let skus = format!("/sellers/{seller}/skus");
        for body in [
            json!({ "uom": "EA", "price": 1 }),
            json!({ "sku_name": " ", "uom": "EA", "price": 1 }),
            json!({ "sku_name": "Cola", "uom": "CASE", "price": 1 }),
            json!({ "sku_name": "Cola", "uom": "ea", "price": 1 }),
            json!({ "sku_name": "Cola", "uom": "EA" }),
            json!({ "sku_name": "Cola", "uom": "EA", "price": -1 }),
            json!({ "sku_name": "Cola", "uom": "EA", "price": 1.5 }),
            json!({ "sku_name": "Cola", "uom": "EA", "price": 1, "detail": "" }),
            json!({ "sku_name": "Cola", "uom": "EA", "price": 1, "id": MISSING_ID }),
        ] {
            let (status, error) = send(&app, Method::POST, &skus, Some(body.clone())).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body} {error}");
            assert!(error["error"].is_string());
        }
        assert!(ids(&skus_page(&app, &seller, "").await).is_empty());

        for (uri, expected) in [
            (format!("{skus}?limit=0"), StatusCode::UNPROCESSABLE_ENTITY),
            (
                format!("{skus}?limit=101"),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (format!("{skus}?after=x"), StatusCode::BAD_REQUEST),
            ("/sellers/x/skus".to_owned(), StatusCode::BAD_REQUEST),
        ] {
            let (status, _) = send(&app, Method::GET, &uri, None).await;
            assert_eq!(status, expected, "{uri}");
        }
        assert_eq!(
            remove_sku(&app, &seller, "x").await,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn uom_must_be_one_of_the_codes_as_a_json_string() {
        let app = app();
        let seller = create(&app, "Shop").await;
        let skus = format!("/sellers/{seller}/skus");
        // Collected rather than asserted one by one, so a failure shows every wrong answer.
        let mut wrong = Vec::new();
        for uom in [
            json!(null),
            json!(1),
            json!(true),
            json!(["EA"]),
            json!({ "EA": null }),
            json!("ea"),
            json!("CASE"),
        ] {
            let body = json!({ "sku_name": "Cola", "uom": uom, "price": 1 });
            let (status, answer) = send(&app, Method::POST, &skus, Some(body)).await;
            if status != StatusCode::UNPROCESSABLE_ENTITY {
                wrong.push(format!("{uom} -> {status} {answer}"));
            }
        }
        assert!(wrong.is_empty(), "not 422:\n{}", wrong.join("\n"));
        assert!(ids(&skus_page(&app, &seller, "").await).is_empty());

        // A wrong code is answered with the codes that work.
        let (_, error) = add_sku_to(&app, &seller, "Cola", "CASE").await;
        let message = error["error"].as_str().expect("error is a string");
        assert!(message.contains("`EA`, `PC`, `PK`"), "{message}");
    }

    #[tokio::test]
    async fn skus_of_a_missing_or_deleted_seller_are_not_found() {
        let app = app();
        let deleted = create(&app, "Shop").await;
        let sku = new_sku(&app, &deleted, "Cola", "EA").await;
        let (status, _) = send(&app, Method::DELETE, &format!("/sellers/{deleted}"), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        for seller in [MISSING_ID, deleted.as_str()] {
            let uri = format!("/sellers/{seller}/skus");
            let (status, body) = send(&app, Method::GET, &uri, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{seller}");
            assert_eq!(body["error"], "resource not found");
            // Cola EA is still stored for the deleted seller: a 404, not a 409.
            let (status, _) = add_sku_to(&app, seller, "Cola", "EA").await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{seller}");
            let edit = json!({ "price": 1, "detail": null });
            let (status, _) = edit_sku(&app, seller, &sku, edit).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{seller}");
            assert_eq!(
                remove_sku(&app, seller, &sku).await,
                StatusCode::NOT_FOUND,
                "{seller}"
            );
        }
    }

    #[tokio::test]
    async fn json_arrays_are_rejected_and_change_nothing() {
        let app = app();
        let id = create(&app, "Shop").await;
        add_user_to(&app, &id, USERS[0]).await;
        let sku_id = new_sku(&app, &id, "Cola", "EA").await;
        let detail = json!({ "price": 1500, "detail": "325 ml" });
        edit_sku(&app, &id, &sku_id, detail).await;
        let before = stored(&app, &id).await;

        let seller = format!("/sellers/{id}");
        let users = format!("{seller}/users");
        let skus = format!("{seller}/skus");
        let sku = format!("{skus}/{sku_id}");
        let phone = "021234567";
        let address = &details("x")["address"];
        let address_fields_in_order = json!(["1 Rd", "a", "b", "c", "10110", "TH"]);
        let create_array = json!([TENANT, "Array", phone, address]);
        let mut create_address = create_body(TENANT, "Array address");
        create_address["address"] = address_fields_in_order.clone();
        let mut update_address = details("Updated address");
        update_address["address"] = address_fields_in_order;

        let mut wrong = Vec::new();
        for (method, uri, body, error_contains) in [
            (Method::POST, "/sellers", create_array, "JSON object"),
            (
                Method::PUT,
                &seller,
                json!(["Updated", phone, address]),
                "JSON object",
            ),
            (Method::POST, &users, json!([USERS[1]]), "JSON object"),
            (
                Method::POST,
                &skus,
                json!(["arr", "EA", 1, null]),
                "JSON object",
            ),
            (Method::PUT, &sku, json!([7, null]), "JSON object"),
            (Method::POST, "/sellers", create_address, "address"),
            (Method::PUT, &seller, update_address, "address"),
        ] {
            let case = format!("{method} {uri} {body}");
            let (status, answer) = send(&app, method, uri, Some(body)).await;
            let explained = answer["error"]
                .as_str()
                .is_some_and(|message| message.contains(error_contains));
            if status != StatusCode::UNPROCESSABLE_ENTITY || !explained {
                wrong.push(format!("{case}\n    -> {status} {answer}"));
            }
        }
        let after = stored(&app, &id).await;
        if after != before {
            wrong.push(format!(
                "stored data changed\n    from {before}\n    to   {after}"
            ));
        }
        assert!(
            wrong.is_empty(),
            "{} wrong, expected 422 and no change:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    #[tokio::test]
    async fn broken_json_is_a_bad_request() {
        let app = app();
        let uri = format!("/sellers/{MISSING_ID}/skus/{MISSING_ID}");
        for text in [r#"{"price":7,"#, "[7,", "[7,null] x"] {
            let (status, error) = send_text(&app, Method::PUT, &uri, Some(text.to_owned())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{text} {error}");
        }
    }
}
