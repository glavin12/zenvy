use axum::{
    Json,
    extract::{FromRequest, Request},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub(crate) type Result<T> = std::result::Result<T, ApiError>;
pub(crate) type JsonResponse = (StatusCode, Json<Value>);

pub(crate) struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    details: Value,
}

impl ApiError {
    pub(crate) fn is_rate_limit(&self) -> bool {
        self.status == StatusCode::TOO_MANY_REQUESTS
    }

    pub(crate) fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
            details: Value::Null,
        }
    }

    pub(crate) fn invalid(field: &str, message: &'static str) -> Self {
        let mut error = Self::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_input", message);
        error.details = json!({"field": field});
        error
    }

    pub(crate) fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Resource not found.")
    }

    pub(crate) fn conflict(revision: i64) -> Self {
        let mut error = Self::new(
            StatusCode::CONFLICT,
            "revision_conflict",
            "Refresh the resource before trying again.",
        );
        error.details = json!({"current_revision": revision});
        error
    }

    pub(crate) fn unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "backend_unavailable",
            "The service is temporarily unavailable.",
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({"error": {"code": self.code, "message": self.message, "details": self.details}}))).into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        // Database errors can contain bound candidate data. Keep only the SQLSTATE.
        let code = error.as_database_error().and_then(|error| error.code());
        eprintln!(
            "Database operation failed (SQLSTATE {})",
            code.as_deref().unwrap_or("unavailable")
        );
        Self::unavailable()
    }
}

pub(crate) struct Body<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(value)| Self(value))
            .map_err(|error| {
                if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    ApiError::new(
                        error.status(),
                        "payload_too_large",
                        "Request body exceeds 64 KiB.",
                    )
                } else {
                    ApiError::invalid("body", "Send a valid JSON body for this operation.")
                }
            })
    }
}
