//! Tenant configuration endpoint — serves the public subset of [`BrandConfig`]
//! to the frontend so it can dynamically theme itself per brand.

use axum::Json;
use axum::extract::State;
use ecom_core::brand_config::{FeatureFlags, PublicBrandConfig};

use crate::state::AppState;

/// `GET /api/v1/tenant/config` — public brand configuration for the frontend.
///
/// Returns the [`PublicBrandConfig`] subset (no secrets, no API keys).
/// The frontend fetches this at startup to configure theming, locales,
/// payment methods, navigation, and feature flags.
///
/// Feature flags are merged at runtime: compiled `BrandConfig` defaults
/// are overlaid with any database overrides set via the admin panel.
pub async fn tenant_config(State(state): State<AppState>) -> Json<PublicBrandConfig> {
    let mut config = state.brand_config().public();

    // Apply runtime feature-flag overrides from the database.
    if let Ok(overrides) = state.feature_flags().list_all().await
        && !overrides.is_empty()
    {
        config.features = apply_feature_overrides(&config.features, &overrides);
    }

    Json(config)
}

/// Overlay database overrides onto the compiled feature defaults.
fn apply_feature_overrides(
    defaults: &FeatureFlags,
    overrides: &[ecom_db::repositories::feature_flag_repo::FeatureOverrideRow],
) -> FeatureFlags {
    let mut result = defaults.clone();
    for row in overrides {
        match row.feature_key.as_str() {
            "customer_accounts" => result.customer_accounts = row.is_enabled,
            "reviews" => result.reviews = row.is_enabled,
            "subscriptions" => result.subscriptions = row.is_enabled,
            "batch_tracking" => result.batch_tracking = row.is_enabled,
            "analytics" => result.analytics = row.is_enabled,
            "blog" => result.blog = row.is_enabled,
            "wishlist" => result.wishlist = row.is_enabled,
            "product_comparison" => result.product_comparison = row.is_enabled,
            "refunds" => result.refunds = row.is_enabled,
            "b2b_orders" => result.b2b_orders = row.is_enabled,
            "crypto_payments" => result.crypto_payments = row.is_enabled,
            "gocardless_ibp" => result.gocardless_ibp = row.is_enabled,
            "gocardless" => result.gocardless = row.is_enabled,
            "stripe_payments" => result.stripe_payments = row.is_enabled,
            "loyalty_program" => result.loyalty_program = row.is_enabled,
            "abandoned_cart" => result.abandoned_cart = row.is_enabled,
            "reorder_reminders" => result.reorder_reminders = row.is_enabled,
            "capi_tracking" => result.capi_tracking = row.is_enabled,
            "fraud_detection" => result.fraud_detection = row.is_enabled,
            "dynamic_pricing" => result.dynamic_pricing = row.is_enabled,
            "regulatory_scanner" => result.regulatory_scanner = row.is_enabled,
            "gdpr_tools" => result.gdpr_tools = row.is_enabled,
            "fena" => result.fena = row.is_enabled,
            _ => {
                tracing::warn!(
                    key = %row.feature_key,
                    "Unknown feature override key in database — ignoring"
                );
            }
        }
    }
    result
}
