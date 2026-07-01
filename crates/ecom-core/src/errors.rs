//! Unified error type for the KP e-commerce platform.
//!
//! [`CoreError`] is the canonical error type used across all API
//! handlers. It implements [`IntoResponse`] so it can be returned
//! directly from any Axum handler and will be converted to a properly
//! shaped JSON error response with the correct HTTP status code.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::api::ApiError;

/// Core error type used across all API handlers.
#[derive(Debug, thiserror::Error)]
#[allow(missing_docs)]
#[non_exhaustive]
pub enum CoreError {
    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Validation error: {0}")]
    Validation(String),

    #[error("Conflict: {0}")]
    Conflict(String),

    #[error("Unauthorized")]
    Unauthorized,

    #[error("Forbidden: {0}")]
    Forbidden(String),

    #[error("Bad request: {0}")]
    BadRequest(String),

    #[error("Internal server error")]
    Internal(#[from] anyhow::Error),
}

impl CoreError {
    /// Returns the HTTP status code for this error.
    #[must_use]
    pub const fn status_code(&self) -> StatusCode {
        match self {
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Validation(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Returns the error code string for API responses.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "NOT_FOUND",
            Self::Validation(_) => "VALIDATION_ERROR",
            Self::Unauthorized => "UNAUTHORIZED",
            Self::Forbidden(_) => "FORBIDDEN",
            Self::Conflict(_) => "CONFLICT",
            Self::BadRequest(_) => "BAD_REQUEST",
            Self::Internal(_) => "INTERNAL_ERROR",
        }
    }
}

impl IntoResponse for CoreError {
    fn into_response(self) -> Response {
        let status = self.status_code();
        let code = self.error_code();
        let message = self.to_string();

        if let Self::Internal(ref err) = self {
            tracing::error!(error = %err, "Internal error");
        }

        let body = ApiError::new(code, message);
        (status, Json(body)).into_response()
    }
}

impl From<sqlx::Error> for CoreError {
    fn from(err: sqlx::Error) -> Self {
        match err {
            sqlx::Error::RowNotFound => Self::NotFound("Resource not found".into()),
            sqlx::Error::Database(ref db_err) => {
                if db_err.code().is_some_and(|c| c == "23505") {
                    Self::Conflict("Duplicate entry".into())
                } else {
                    Self::Internal(err.into())
                }
            }
            _ => Self::Internal(err.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── status_code ────────────────────────────────────────────────────

    #[test]
    fn not_found_status_code() {
        let err = CoreError::NotFound("test".into());
        assert_eq!(err.status_code(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn validation_status_code() {
        let err = CoreError::Validation("test".into());
        assert_eq!(err.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[test]
    fn conflict_status_code() {
        let err = CoreError::Conflict("test".into());
        assert_eq!(err.status_code(), StatusCode::CONFLICT);
    }

    #[test]
    fn unauthorized_status_code() {
        let err = CoreError::Unauthorized;
        assert_eq!(err.status_code(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn forbidden_status_code() {
        let err = CoreError::Forbidden("test".into());
        assert_eq!(err.status_code(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn bad_request_status_code() {
        let err = CoreError::BadRequest("test".into());
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn internal_status_code() {
        let err = CoreError::Internal(anyhow::anyhow!("boom"));
        assert_eq!(err.status_code(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    // ── error_code ─────────────────────────────────────────────────────

    #[test]
    fn not_found_error_code() {
        let err = CoreError::NotFound("test".into());
        assert_eq!(err.error_code(), "NOT_FOUND");
    }

    #[test]
    fn validation_error_code() {
        let err = CoreError::Validation("test".into());
        assert_eq!(err.error_code(), "VALIDATION_ERROR");
    }

    #[test]
    fn conflict_error_code() {
        let err = CoreError::Conflict("test".into());
        assert_eq!(err.error_code(), "CONFLICT");
    }

    #[test]
    fn unauthorized_error_code() {
        let err = CoreError::Unauthorized;
        assert_eq!(err.error_code(), "UNAUTHORIZED");
    }

    #[test]
    fn forbidden_error_code() {
        let err = CoreError::Forbidden("test".into());
        assert_eq!(err.error_code(), "FORBIDDEN");
    }

    #[test]
    fn bad_request_error_code() {
        let err = CoreError::BadRequest("test".into());
        assert_eq!(err.error_code(), "BAD_REQUEST");
    }

    #[test]
    fn internal_error_code() {
        let err = CoreError::Internal(anyhow::anyhow!("boom"));
        assert_eq!(err.error_code(), "INTERNAL_ERROR");
    }

    // ── Display (thiserror) ────────────────────────────────────────────

    #[test]
    fn not_found_display() {
        let err = CoreError::NotFound("widget".into());
        assert_eq!(format!("{err}"), "Not found: widget");
    }

    #[test]
    fn validation_display() {
        let err = CoreError::Validation("name required".into());
        assert_eq!(format!("{err}"), "Validation error: name required");
    }

    #[test]
    fn conflict_display() {
        let err = CoreError::Conflict("email taken".into());
        assert_eq!(format!("{err}"), "Conflict: email taken");
    }

    #[test]
    fn unauthorized_display() {
        let err = CoreError::Unauthorized;
        assert_eq!(format!("{err}"), "Unauthorized");
    }

    #[test]
    fn forbidden_display() {
        let err = CoreError::Forbidden("admin only".into());
        assert_eq!(format!("{err}"), "Forbidden: admin only");
    }

    #[test]
    fn bad_request_display() {
        let err = CoreError::BadRequest("missing field".into());
        assert_eq!(format!("{err}"), "Bad request: missing field");
    }

    #[test]
    fn internal_display() {
        let err = CoreError::Internal(anyhow::anyhow!("something broke"));
        assert_eq!(format!("{err}"), "Internal server error");
    }

    // ── From<sqlx::Error> ──────────────────────────────────────────────

    #[test]
    fn sqlx_row_not_found_becomes_not_found() {
        let err = CoreError::from(sqlx::Error::RowNotFound);
        assert_eq!(err.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(err.error_code(), "NOT_FOUND");
    }

    // ── All status codes are distinct ──────────────────────────────────

    #[test]
    fn all_status_codes_are_distinct() {
        let errors: Vec<CoreError> = vec![
            CoreError::NotFound(String::new()),
            CoreError::Validation(String::new()),
            CoreError::Conflict(String::new()),
            CoreError::Unauthorized,
            CoreError::Forbidden(String::new()),
            CoreError::BadRequest(String::new()),
            CoreError::Internal(anyhow::anyhow!("")),
        ];
        let codes: Vec<StatusCode> = errors.iter().map(super::CoreError::status_code).collect();
        let unique: std::collections::HashSet<_> = codes.iter().collect();
        assert_eq!(unique.len(), codes.len());
    }

    #[test]
    fn all_error_codes_are_distinct() {
        let errors: Vec<CoreError> = vec![
            CoreError::NotFound(String::new()),
            CoreError::Validation(String::new()),
            CoreError::Conflict(String::new()),
            CoreError::Unauthorized,
            CoreError::Forbidden(String::new()),
            CoreError::BadRequest(String::new()),
            CoreError::Internal(anyhow::anyhow!("")),
        ];
        let codes: Vec<&str> = errors.iter().map(super::CoreError::error_code).collect();
        let unique: std::collections::HashSet<_> = codes.iter().collect();
        assert_eq!(unique.len(), codes.len());
    }

    // ── Debug format ───────────────────────────────────────────────────

    #[test]
    fn core_error_debug() {
        let err = CoreError::NotFound("test".into());
        let debug = format!("{err:?}");
        assert!(debug.contains("NotFound"));
    }
}
