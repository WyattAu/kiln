//! Admin theme editing (G-STORE-01: per-merchant theme without code).
//!
//! Overrides are validated before storage: palette steps must be hex
//! colours, fonts and radius bounded strings. tenant/config merges the
//! patch over the compiled brand.toml theme; the 60s config cache is
//! dropped on write so storefronts pick changes up promptly.

use axum::extract::State;
use axum::Json;
use ecom_core::brand_config::ThemeConfig;
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::theme_repo::ThemeRepo;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

const PALETTE_STEPS: [&str; 10] =
    ["50", "100", "200", "300", "400", "500", "600", "700", "800", "900"];

fn valid_hex(value: &str) -> bool {
    value.len() == 7
        && value.starts_with('#')
        && value[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Validate an override patch. Allowed top-level keys mirror
/// `[brand.theme]` in brand.toml.
fn validate(patch: &Value) -> Result<(), CoreError> {
    let Some(map) = patch.as_object() else {
        return Err(CoreError::BadRequest("theme must be an object".into()));
    };
    for (key, value) in map {
        match key.as_str() {
            "primary_palette" | "surface_palette" => {
                let Some(palette) = value.as_object() else {
                    return Err(CoreError::BadRequest(
                        format!("{key} must be an object"),
                    ));
                };
                if palette.is_empty() {
                    return Err(CoreError::BadRequest(format!(
                        "{key} must provide all ten steps"
                    )));
                }
                for step in PALETTE_STEPS {
                    match palette.get(step).and_then(Value::as_str) {
                        Some(color) if valid_hex(color) => {}
                        Some(other) => {
                            return Err(CoreError::BadRequest(format!(
                                "{key}.{step}: expected #rrggbb, got '{other}'"
                            )));
                        }
                        None => {
                            return Err(CoreError::BadRequest(format!(
                                "{key}: missing step {step} (all ten steps required)"
                            )));
                        }
                    }
                }
                for stray in palette.keys() {
                    if !PALETTE_STEPS.contains(&stray.as_str()) {
                        return Err(CoreError::BadRequest(format!(
                            "{key}: unknown step '{stray}'"
                        )));
                    }
                }
            }
            "font_sans" | "font_serif" | "border_radius" => {
                let Some(text) = value.as_str() else {
                    return Err(CoreError::BadRequest(format!("{key} must be a string")));
                };
                if text.is_empty() || text.len() > 300 {
                    return Err(CoreError::BadRequest(format!(
                        "{key} must be 1..=300 characters"
                    )));
                }
                if key == "border_radius"
                    && !text.ends_with("rem")
                    && !text.ends_with("px")
                {
                    return Err(CoreError::BadRequest(
                        "border_radius must end in rem or px".into(),
                    ));
                }
            }
            other => {
                return Err(CoreError::BadRequest(format!(
                    "unknown theme key '{other}' (allowed: primary_palette, \
                     surface_palette, font_sans, font_serif, border_radius)"
                )));
            }
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct UpdateThemeRequest {
    /// Partial patch over `[brand.theme]`.
    pub theme: Value,
}

/// GET /api/v1/admin/theme — effective theme (file + overrides applied)
/// plus the stored patch for round-trip editing.
pub async fn get_theme(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let overrides = ThemeRepo::new(state.pool().clone())
        .get()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let effective = serde_json::to_value(state.brand_config().brand.theme.clone())
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(json!({
        "effective_theme": deep_merge(effective, overrides.clone()),
        "overrides": overrides,
    }))))
}

/// PUT /api/v1/admin/theme — replace the override patch.
pub async fn update_theme(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<UpdateThemeRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    validate(&body.theme)?;
    ThemeRepo::new(state.pool().clone())
        .upsert(&body.theme, None)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    // Drop the tenant-config cache so storefronts see the new theme on
    // their next fetch instead of waiting out the 60s TTL.
    state.cache().invalidate("tenant:config").await;
    Ok(Json(ApiResponse::ok(json!({
        "updated": true,
        "overrides": body.theme,
    }))))
}

/// DELETE /api/v1/admin/theme — reset to the compiled brand.toml theme.
pub async fn reset_theme(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    ThemeRepo::new(state.pool().clone())
        .upsert(&json!({}), None)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    state.cache().invalidate("tenant:config").await;
    Ok(Json(ApiResponse::ok(json!({ "reset": true }))))
}

/// JSON deep merge (objects recurse; other values replace).
fn deep_merge(mut base: Value, patch: Value) -> Value {
    match (base.as_object_mut(), patch) {
        (Some(base_map), Value::Object(patch_map)) => {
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

/// Keep ThemeConfig import used (effective theme type-level doc anchor).
#[allow(dead_code)]
type _ThemeAnchor = ThemeConfig;
