//! Tenant configuration endpoint — serves the public subset of [`BrandConfig`]
//! to the frontend so it can dynamically theme itself per brand.

use axum::Json;
use axum::extract::State;
use ecom_core::brand_config::PublicBrandConfig;

use crate::state::AppState;

/// `GET /api/v1/tenant/config` — public brand configuration for the frontend.
///
/// Returns the [`PublicBrandConfig`] subset (no secrets, no API keys).
/// The frontend fetches this at startup to configure theming, locales,
/// payment methods, navigation, and feature flags.
pub async fn tenant_config(State(state): State<AppState>) -> Json<PublicBrandConfig> {
    Json(state.brand_config().public())
}
