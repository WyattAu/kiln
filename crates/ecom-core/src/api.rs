//! API response and error envelope types.
//!
//! Every API endpoint returns [`ApiResponse<T>`] on success or
//! `CoreError` (converted to a JSON error body) on failure. The envelope
//! shape is `{ success: bool, data: T }` for success and
//! `{ success: false, error: { code, message } }` for errors.
// Module-level: the utoipa ToSchema derive (feature `utoipa`, active
// under workspace feature-unification via ecom-http) generates if-lets
// that trip `option_if_let_else` with spans this module cannot
// attribute to real code — struct/field-level allows don't reach the
// derive-helper expansion.
#![allow(clippy::option_if_let_else)]

use serde::Serialize;

/// Standard API success response wrapper.
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[derive(Debug, Serialize)]
pub struct ApiResponse<T> {
    /// `true` for every success response. Always `true` for `ApiResponse`.
    pub success: bool,
    /// The payload. Type varies per endpoint.
    pub data: T,
}

impl<T: Serialize> ApiResponse<T> {
    /// Create a success response.
    #[must_use]
    pub const fn ok(data: T) -> Self {
        Self {
            success: true,
            data,
        }
    }
}

/// Standard API error response.
#[derive(Debug, Serialize)]
pub struct ApiError {
    /// `false` for every error response. Always `false` for `ApiError`.
    pub success: bool,
    /// The structured error detail.
    pub error: ApiErrorDetail,
}

/// Detailed error information.
#[derive(Debug, Serialize)]
pub struct ApiErrorDetail {
    /// Stable machine-readable error code (e.g. `"NOT_FOUND"`, `"VALIDATION"`).
    pub code: &'static str,
    /// Human-readable error message safe to surface to clients.
    pub message: String,
}

impl ApiError {
    /// Create an error response.
    #[must_use]
    pub const fn new(code: &'static str, message: String) -> Self {
        Self {
            success: false,
            error: ApiErrorDetail { code, message },
        }
    }
}
