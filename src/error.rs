//! Centralised HTTP error type. Every handler returns `Result<_, AppError>`, and
//! this module decides the status code and JSON body for each failure.

use axum::{
    Json,
    extract::rejection::{JsonRejection, PathRejection, QueryRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;

use crate::repo::RepoError;

/// All errors a handler can return.
///
/// `#[from]` (from `thiserror`) generates `From` impls, so the `?` operator
/// converts the source error into `AppError` automatically.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// The seller does not exist or has been soft-deleted, or the user or
    /// SKU is not in it.
    #[error("resource not found")]
    NotFound,
    /// A unique value already exists: a seller name in a tenant, or a user or SKU in a
    /// seller.
    #[error("{0}")]
    Conflict(&'static str),
    /// The request was well-formed but semantically invalid.
    #[error("{0}")]
    Validation(String),
    /// The JSON body could not be read or deserialized.
    #[error(transparent)]
    Json(#[from] JsonRejection),
    /// A path parameter (e.g. a non-UUID id) could not be parsed.
    #[error(transparent)]
    Path(#[from] PathRejection),
    /// The query string could not be parsed.
    #[error(transparent)]
    Query(#[from] QueryRejection),
    /// Unexpected failure. Logged in full, but hidden from the client.
    #[error("internal server error")]
    Internal(#[from] anyhow::Error),
}

impl From<RepoError> for AppError {
    fn from(error: RepoError) -> Self {
        match error {
            RepoError::NameTaken => Self::Conflict("seller name already taken"),
            RepoError::UserAlreadyInSeller => Self::Conflict("user already in seller"),
            RepoError::SkuAlreadyInSeller => Self::Conflict("sku already in seller"),
            RepoError::Backend(source) => Self::Internal(source),
        }
    }
}

/// JSON body returned for every error: `{"error": "..."}`.
#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, error) = match &self {
            Self::NotFound => (StatusCode::NOT_FOUND, self.to_string()),
            Self::Conflict(message) => (StatusCode::CONFLICT, (*message).to_owned()),
            Self::Validation(message) => (StatusCode::UNPROCESSABLE_ENTITY, message.clone()),
            // axum's rejections already know their status (400, 415, 422, ...).
            Self::Json(rejection) => (rejection.status(), rejection.body_text()),
            Self::Path(rejection) => (rejection.status(), rejection.body_text()),
            Self::Query(rejection) => (rejection.status(), rejection.body_text()),
            Self::Internal(source) => {
                // `?source` logs with Debug formatting, which includes the anyhow context chain.
                tracing::error!(error = ?source, "internal error");
                (StatusCode::INTERNAL_SERVER_ERROR, self.to_string())
            }
        };
        (status, Json(ErrorBody { error })).into_response()
    }
}

#[cfg(test)]
mod tests {
    use http_body_util::BodyExt;

    use super::*;

    async fn render(error: AppError) -> (StatusCode, serde_json::Value) {
        let response = error.into_response();
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body is readable")
            .to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).expect("body is JSON"),
        )
    }

    #[tokio::test]
    async fn variants_map_to_expected_status_and_json_body() {
        let cases = [
            (
                AppError::NotFound,
                StatusCode::NOT_FOUND,
                "resource not found",
            ),
            (
                AppError::Conflict("seller name already taken"),
                StatusCode::CONFLICT,
                "seller name already taken",
            ),
            (
                AppError::Validation("bad limit".to_owned()),
                StatusCode::UNPROCESSABLE_ENTITY,
                "bad limit",
            ),
        ];
        for (error, expected_status, expected_message) in cases {
            let (status, body) = render(error).await;
            assert_eq!(status, expected_status);
            assert_eq!(body["error"], expected_message);
        }
    }

    #[tokio::test]
    async fn internal_error_does_not_leak_details() {
        let (status, body) =
            render(AppError::Internal(anyhow::anyhow!("db password=hunter2"))).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["error"], "internal server error");
    }

    #[test]
    fn repo_errors_convert_to_app_errors() {
        assert!(matches!(
            AppError::from(RepoError::NameTaken),
            AppError::Conflict("seller name already taken")
        ));
        assert!(matches!(
            AppError::from(RepoError::UserAlreadyInSeller),
            AppError::Conflict("user already in seller")
        ));
        assert!(matches!(
            AppError::from(RepoError::SkuAlreadyInSeller),
            AppError::Conflict("sku already in seller")
        ));
        assert!(matches!(
            AppError::from(RepoError::Backend(anyhow::anyhow!("boom"))),
            AppError::Internal(_)
        ));
    }
}
