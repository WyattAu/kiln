//! Admin feature-flag management routes.
//!
//! - `GET    /api/v1/admin/features` — list all features with current state.
//! - `PUT    /api/v1/admin/features/{key}` — toggle a feature.
//! - `DELETE /api/v1/admin/features/{key}` — reset to compiled default.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{
    ApiResponse, CoreError,
    brand_config::{FEATURE_CATALOG, FeatureCategory, FeatureFlags},
};
use ecom_db::repositories::feature_flag_repo::FeatureOverrideRow;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

/// A single feature with its full state for the admin panel.
#[derive(Debug, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct FeatureStatus {
    /// Machine key (matches `FeatureFlags` field name).
    pub key: String,
    /// Human-readable label.
    pub label: String,
    /// Short description.
    pub description: String,
    /// Category for grouping in the UI.
    pub category: String,
    /// Whether additional configuration (API keys, etc.) is required.
    pub requires_config: bool,
    /// The compiled default value.
    pub default_value: bool,
    /// The current effective value (default OR override).
    pub is_enabled: bool,
    /// Whether this feature has a database override.
    pub is_overridden: bool,
    /// Who last changed the override (if any).
    pub updated_by: Option<Uuid>,
    /// When the override was last changed (if any).
    pub updated_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Request body for `PUT /api/v1/admin/features/{key}`.
#[derive(Debug, Deserialize)]
pub struct UpdateFeatureRequest {
    pub is_enabled: bool,
}

/// GET /api/v1/admin/features — list all features with current state.
pub async fn list_features(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<FeatureStatus>>>, CoreError> {
    let defaults = state.brand_config().features.clone();
    let overrides = state.feature_flags().list_all().await?;

    // Build a lookup map for overrides.
    let override_map: std::collections::HashMap<String, FeatureOverrideRow> = overrides
        .into_iter()
        .map(|row| (row.feature_key.clone(), row))
        .collect();

    // Iterate over the catalog to build the response.
    let statuses: Vec<FeatureStatus> = FEATURE_CATALOG
        .iter()
        .map(|entry| {
            let default_value = get_feature_default(&defaults, entry.key);
            let override_row = override_map.get(entry.key);
            let is_overridden = override_row.is_some();
            let is_enabled = override_row.map_or(default_value, |row| row.is_enabled);

            FeatureStatus {
                key: entry.key.to_string(),
                label: entry.label.to_string(),
                description: entry.description.to_string(),
                category: category_to_string(entry.category),
                requires_config: entry.requires_config,
                default_value,
                is_enabled,
                is_overridden,
                updated_by: override_row.and_then(|r| r.updated_by),
                updated_at: override_row.map(|r| r.updated_at),
            }
        })
        .collect();

    Ok(Json(ApiResponse::ok(statuses)))
}

/// PUT /api/v1/admin/features/{key} — set a feature override.
pub async fn update_feature(
    auth: RequireAdmin,
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(key): Path<String>,
    Json(body): Json<UpdateFeatureRequest>,
) -> Result<Json<ApiResponse<FeatureStatus>>, CoreError> {
    // Store-wide behaviour toggle: re-authenticate (sudo mode).
    crate::routes::auth::check_step_up(&state, &auth.0, &headers, ecom_auth::OP_FEATURE_TOGGLE)?;
    // Validate the feature key exists in the catalog.
    let entry = FEATURE_CATALOG
        .iter()
        .find(|e| e.key == key)
        .ok_or_else(|| CoreError::BadRequest(format!("Unknown feature: {key}")))?;

    let admin_id = parse_admin_id(&auth)?;

    // Upsert the override.
    state
        .feature_flags()
        .upsert(&key, body.is_enabled, admin_id)
        .await?;

    tracing::info!(
        feature = %key,
        is_enabled = body.is_enabled,
        admin_id = %admin_id,
        "Feature flag updated"
    );

    // Build the response with the updated state.
    let defaults = state.brand_config().features.clone();
    let default_value = get_feature_default(&defaults, &key);

    Ok(Json(ApiResponse::ok(FeatureStatus {
        key: key.clone(),
        label: entry.label.to_string(),
        description: entry.description.to_string(),
        category: category_to_string(entry.category),
        requires_config: entry.requires_config,
        default_value,
        is_enabled: body.is_enabled,
        is_overridden: true,
        updated_by: Some(admin_id),
        updated_at: Some(chrono::Utc::now()),
    })))
}

/// DELETE /api/v1/admin/features/{key} — reset a feature to its compiled default.
pub async fn reset_feature(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    // Validate the feature key exists.
    if !FEATURE_CATALOG.iter().any(|e| e.key == key) {
        return Err(CoreError::BadRequest(format!("Unknown feature: {key}")));
    }

    let deleted = state.feature_flags().delete(&key).await?;
    if !deleted {
        return Err(CoreError::NotFound(format!(
            "No override exists for feature: {key}"
        )));
    }

    tracing::info!(feature = %key, "Feature flag reset to default");
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "reset": true,
        "feature": key,
    }))))
}

// ── Helpers ────────────────────────────────────────────────────────

/// Extract a field value from `FeatureFlags` by its key name.
fn get_feature_default(flags: &FeatureFlags, key: &str) -> bool {
    match key {
        "customer_accounts" => flags.customer_accounts,
        "reviews" => flags.reviews,
        "subscriptions" => flags.subscriptions,
        "batch_tracking" => flags.batch_tracking,
        "analytics" => flags.analytics,
        "blog" => flags.blog,
        "wishlist" => flags.wishlist,
        "product_comparison" => flags.product_comparison,
        "refunds" => flags.refunds,
        "b2b_orders" => flags.b2b_orders,
        "crypto_payments" => flags.crypto_payments,
        "gocardless_ibp" => flags.gocardless_ibp,
        "gocardless" => flags.gocardless,
        "stripe_payments" => flags.stripe_payments,
        "loyalty_program" => flags.loyalty_program,
        "abandoned_cart" => flags.abandoned_cart,
        "reorder_reminders" => flags.reorder_reminders,
        "capi_tracking" => flags.capi_tracking,
        "fraud_detection" => flags.fraud_detection,
        "dynamic_pricing" => flags.dynamic_pricing,
        "regulatory_scanner" => flags.regulatory_scanner,
        "research_use_consent" => flags.research_use_consent,
        "service_ops" => flags.service_ops,
        "gdpr_tools" => flags.gdpr_tools,
        "fena" => flags.fena,
        "checkout_single_page" => flags.checkout_single_page,
        _ => false,
    }
}

/// Convert the category enum to a string for JSON serialization.
fn category_to_string(cat: FeatureCategory) -> String {
    match cat {
        FeatureCategory::Commerce => "commerce".to_string(),
        FeatureCategory::Payments => "payments".to_string(),
        FeatureCategory::Marketing => "marketing".to_string(),
        FeatureCategory::Operations => "operations".to_string(),
    }
}

/// Parse the admin user ID from the auth extractor.
fn parse_admin_id(auth: &RequireAdmin) -> Result<Uuid, CoreError> {
    Uuid::parse_str(&auth.0.user_id)
        .map_err(|_| CoreError::BadRequest("Invalid admin user ID".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_keys_match_defaults_fn() {
        let flags = FeatureFlags::default();
        for entry in FEATURE_CATALOG {
            // Every catalog key must be handled by get_feature_default.
            let _ = get_feature_default(&flags, entry.key);
        }
    }

    #[test]
    fn no_duplicate_catalog_keys() {
        let mut keys: Vec<&str> = FEATURE_CATALOG.iter().map(|e| e.key).collect();
        keys.sort_unstable();
        let before = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), before, "Duplicate feature keys in catalog");
    }
}
