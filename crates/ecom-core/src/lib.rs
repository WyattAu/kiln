//! # E-Commerce Core
//!
//! Domain types, enums, errors, pagination, money, and brand configuration.
//!
//! This crate is the foundation of the platform — all other crates depend on it.
//! It contains:
//! - **Enums** (`enums`): order/payment status, user roles, crypto coins, etc.
//! - **Typed IDs** (`types`): strongly-typed UUID newtypes for compile-time safety.
//! - **Money** (`money`): fixed-point decimal wrapper for financial calculations.
//! - **Pagination** (`pagination`): page/page-size request and response envelopes.
//! - **API envelope** (`api`): the canonical `{ success, data }` response shape.
//! - **Errors** (`errors`): the unified `CoreError` enum with HTTP status mapping.
//! - **Brand configuration** (`brand_config`): typed, versioned `BrandConfig` schema.

pub mod api;
pub mod brand_config;
pub mod enums;
pub mod errors;
pub mod money;
pub mod pagination;
pub mod types;

pub use api::{ApiError, ApiErrorDetail, ApiResponse};
pub use brand_config::BrandConfig;
pub use enums::*;
pub use errors::CoreError;
pub use money::Money;
pub use pagination::{PaginatedResponse, PaginationParams};
