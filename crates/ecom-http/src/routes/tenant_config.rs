//! Tenant configuration endpoint — serves the public subset of [`BrandConfig`]
//! to the frontend so it can dynamically theme itself per brand.

use std::time::Duration;

use axum::Json;
use axum::extract::State;
use ecom_core::brand_config::{FeatureFlags, PublicBrandConfig};

use crate::state::AppState;

const CONFIG_CACHE_TTL: Duration = Duration::from_mins(1);

/// `GET /api/v1/tenant/config` — public brand configuration for the frontend.
///
/// Returns the [`PublicBrandConfig`] subset (no secrets, no API keys).
/// The frontend fetches this at startup to configure theming, locales,
/// payment methods, navigation, and feature flags.
///
/// Feature flags are merged at runtime: compiled `BrandConfig` defaults
/// are overlaid with any database overrides set via the admin panel.
/// Payment provider `enabled` status is synced from feature flags.
///
/// Cached for 60 seconds to avoid querying the database on every page load.
pub async fn tenant_config(State(state): State<AppState>) -> Json<PublicBrandConfig> {
    // Check cache first (cached as JSON Value since PublicBrandConfig
    // does not implement Deserialize)
    let cache = state.cache();
    if let Some(cached) = cache.get::<serde_json::Value>("tenant:config").await
        && let Ok(config) = serde_json::from_value::<PublicBrandConfig>(cached)
    {
        return Json(config);
    }

    let mut config = state.brand_config().public();

    // Apply runtime feature-flag overrides from the database.
    if let Ok(overrides) = state.feature_flags().list_all().await
        && !overrides.is_empty()
    {
        config.features = apply_feature_overrides(&config.features, &overrides);
    }

    // Sync payment provider enabled status from feature flags
    sync_payment_providers(&mut config.payments, &config.features);

    // Apply DB theme overrides (G-STORE-01) over the compiled theme.
    // Partial patches are merged key-wise; invalid patches leave the
    // file theme untouched (the admin API validates before storing).
    if let Ok(overrides) = ecom_db::repositories::theme_repo::ThemeRepo::new(state.pool().clone())
        .get()
        .await
        && overrides.as_object().is_some_and(|o| !o.is_empty())
    {
        let current = match serde_json::to_value(&config.theme) {
            Ok(v) => v,
            Err(_) => serde_json::json!({}),
        };
        let merged = deep_merge(current, overrides);
        if let Ok(theme) = serde_json::from_value(merged) {
            config.theme = theme;
        }
    }

    // Cache as JSON value for 60 seconds
    if let Ok(json) = serde_json::to_value(&config) {
        cache.set("tenant:config", &json, CONFIG_CACHE_TTL).await;
    }

    Json(config)
}

/// Map feature flags to payment provider enabled status.
///
/// This ensures the admin dashboard feature-flag toggles control which
/// payment methods appear in the checkout, without requiring engine code
/// changes or route commenting.
fn sync_payment_providers(
    payments: &mut ecom_core::brand_config::PublicPaymentConfig,
    flags: &FeatureFlags,
) {
    for provider in &mut payments.providers {
        let enabled = match provider.key.as_str() {
            "fena" => flags.fena,
            "crypto" => flags.crypto_payments,
            "gocardless" => flags.gocardless,
            "gocardless_ibp" => flags.gocardless_ibp,
            "stripe" => flags.stripe_payments,
            "paypal" => flags.paypal_payments,
            "wallid" => flags.wallid_payments,
            "bacs_dd" => false, // No dedicated flag yet — controlled by config only
            "niftipay" => flags.niftipay_payments,
            _ => provider.enabled, // Unknown providers keep their config default
        };
        provider.enabled = enabled;
    }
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
            "research_use_consent" => result.research_use_consent = row.is_enabled,
            "service_ops" => result.service_ops = row.is_enabled,
            "gdpr_tools" => result.gdpr_tools = row.is_enabled,
            "fena" => result.fena = row.is_enabled,
            "niftipay_payments" => result.niftipay_payments = row.is_enabled,
            "wallid_payments" => result.wallid_payments = row.is_enabled,
            "paypal_payments" => result.paypal_payments = row.is_enabled,
            "apple_google_pay" => result.apple_google_pay = row.is_enabled,
            "bulk_pricing" => result.bulk_pricing = row.is_enabled,
            "customer_groups" => result.customer_groups = row.is_enabled,
            "email_marketing" => result.email_marketing = row.is_enabled,
            "rag_copilot" => result.rag_copilot = row.is_enabled,
            "affiliate_program" => result.affiliate_program = row.is_enabled,
            "testimonials" => result.testimonials = row.is_enabled,
            "hero_imagery" => result.hero_imagery = row.is_enabled,
            "product_faqs" => result.product_faqs = row.is_enabled,
            "faceted_filters" => result.faceted_filters = row.is_enabled,
            "sticky_mobile_cart" => result.sticky_mobile_cart = row.is_enabled,
            "quality_page" => result.quality_page = row.is_enabled,
            "social_proof" => result.social_proof = row.is_enabled,
            "press_bar" => result.press_bar = row.is_enabled,
            "image_cdn" => result.image_cdn = row.is_enabled,
            "express_checkout" => result.express_checkout = row.is_enabled,
            "checkout_single_page" => result.checkout_single_page = row.is_enabled,
            "solubility_data" => result.solubility_data = row.is_enabled,
            "sds_download" => result.sds_download = row.is_enabled,
            "pubchem_links" => result.pubchem_links = row.is_enabled,
            "product_videos" => result.product_videos = row.is_enabled,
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

/// Recursive JSON merge: objects merge key-wise, everything else is
/// replaced by the override value.
fn deep_merge(mut base: serde_json::Value, patch: serde_json::Value) -> serde_json::Value {
    match (base.as_object_mut(), patch) {
        (Some(base_map), serde_json::Value::Object(patch_map)) => {
            for (key, value) in patch_map {
                let merged = match base_map.get(&key) {
                    Some(existing) => deep_merge(existing.clone(), value),
                    None => value,
                };
                base_map.insert(key, merged);
            }
            base
        }
        (_, patch) => patch,
    }
}
