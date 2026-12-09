//! JSON envelope and error contract of HTTP API v1 (04a Abschnitt 2).

use axum::Json;
use axum::extract::{FromRequest, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub const SCHEMA_VERSION: i32 = 1;

/// Error body: `{ "schema_version": 1, "error": { "code", "message", "details" } }`.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    details: Value,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            details: json!({}),
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }

    pub fn unknown_route() -> Self {
        Self::new(StatusCode::NOT_FOUND, "unknown_route", "no such API route")
    }

    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "resource not found")
    }

    pub fn unauthenticated() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "valid session required",
        )
    }

    pub fn forbidden() -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", "permission denied")
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request", message)
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", message)
    }

    /// Internal errors are logged, never echoed: messages may contain paths or SQL.
    pub fn internal(error: impl std::fmt::Display) -> Self {
        let _ = symaira_core_log::default_logger().error(format!("internal error: {error}"));
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal server error",
        )
    }

    /// Store failures: a missing or wrong secret key is a 503 that names the cause (ADR 0009).
    pub fn store(error: crate::store::StoreError) -> Self {
        match error {
            crate::store::StoreError::SecretUnavailable => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "secret_unavailable",
                "the secret key is missing or does not match; check the server's key file",
            ),
            other => Self::internal(other),
        }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = json!({
            "schema_version": SCHEMA_VERSION,
            "error": { "code": self.code, "message": self.message, "details": self.details },
        });
        (self.status, Json(body)).into_response()
    }
}

/// A numeric path key; anything else is an unknown resource.
pub fn parse_id(key: &str) -> Result<i64, ApiError> {
    key.parse().map_err(|_| ApiError::not_found())
}

/// Validates a trimmed non-empty display name within `max_chars`.
pub(crate) fn clean_name(raw: &str, max_chars: usize) -> Result<String, ApiError> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > max_chars {
        return Err(ApiError::invalid(format!(
            "name must have 1 to {max_chars} characters"
        )));
    }
    Ok(name.to_owned())
}

/// Validates a trimmed `http://` or `https://` URL without trailing slashes.
pub(crate) fn clean_http_url(raw: &str) -> Result<String, ApiError> {
    let url = raw.trim().trim_end_matches('/');
    if !(url.starts_with("http://") || url.starts_with("https://")) || url.len() > 500 {
        return Err(ApiError::invalid("url must be an http or https address"));
    }
    Ok(url.to_owned())
}

/// Wraps a successful payload object with `schema_version`.
pub fn ok(mut payload: Value) -> Json<Value> {
    if let Value::Object(map) = &mut payload {
        map.insert("schema_version".into(), json!(SCHEMA_VERSION));
    }
    Json(payload)
}

/// JSON request body whose rejections use the API error contract instead of plain text.
pub struct JsonBody<T>(pub T);

impl<S, T> FromRequest<S> for JsonBody<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(request, state)
            .await
            .map(|Json(value)| JsonBody(value))
            .map_err(|rejection| ApiError::invalid(rejection.body_text()))
    }
}

#[cfg(test)]
mod tests {
    use super::{clean_http_url, clean_name, parse_id};

    #[test]
    fn clean_name_trims_and_rejects_empty_or_too_long() {
        assert_eq!(clean_name("  Alpha  ", 80).unwrap(), "Alpha");
        assert!(clean_name("   ", 80).is_err());
        let long = "a".repeat(81);
        assert!(clean_name(&long, 80).is_err());
    }

    #[test]
    fn clean_http_url_trims_trailing_slashes_and_rejects_non_http() {
        assert_eq!(
            clean_http_url(" https://example.com/// ").unwrap(),
            "https://example.com"
        );
        assert!(clean_http_url("ftp://example.com").is_err());
        let long = format!("https://example.com/{}", "a".repeat(500));
        assert!(clean_http_url(&long).is_err());
    }

    #[test]
    fn parse_id_accepts_digits_only() {
        assert_eq!(parse_id("42").unwrap(), 42);
        assert!(parse_id("abc").is_err());
    }
}
