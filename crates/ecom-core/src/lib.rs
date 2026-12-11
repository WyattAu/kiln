//! # E-Commerce Core
//!
//! Domain types, enums, errors, pagination, money, and brand configuration.
//!
//! This crate is the foundation of the platform — all other crates depend on it.
//! It contains:
//! - **Enums** (`enums`): order/payment status, user roles, crypto coins, etc.
//! - **Typed IDs** (`ids`): strongly-typed UUID newtypes for compile-time safety.
//! - **Money** (`money`): fixed-point decimal wrapper for financial calculations.
//! - **Order Status** (`order_status`): type-safe state machine for order lifecycle.
//! - **Pagination** (`pagination`): page/page-size request and response envelopes.
//! - **API envelope** (`api`): the canonical `{ success, data }` response shape.
//! - **Errors** (`errors`): the unified `CoreError` enum with HTTP status mapping.
//! - **Brand configuration** (`brand_config`): typed, versioned `BrandConfig` schema.

pub mod allowance;
pub mod api;
pub mod brand_config;
pub mod business_days;
pub mod countries;
pub mod embedding;
pub mod enums;
pub mod errors;
pub mod filter;
pub mod fx;
pub mod hooks;
pub mod ids;
pub mod loyalty;
pub mod money;
pub mod order_status;
pub mod pagination;
pub mod payment_lifecycle;
pub mod promotions;
pub mod refund;
pub mod rrf;
pub mod tenancy;
pub mod types;

pub use api::{ApiError, ApiErrorDetail, ApiResponse};
pub use brand_config::BrandConfig;
pub use enums::*;
pub use errors::CoreError;
pub use fx::{
    FX_DEFAULT_SOURCE, FX_DRIFT_TOLERANCE_BPS, FX_LOCK_WINDOW_SECONDS, exceeds_fx_tolerance,
};
pub use ids::*;
pub use money::Money;
pub use order_status::{OrderStatus, TransitionError};
pub use pagination::{PaginatedResponse, PaginationParams};
