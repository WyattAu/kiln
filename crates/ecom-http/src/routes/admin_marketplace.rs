//! Admin: marketplace app management (G-PLATFORM-01).
//!
//! Create apps (client_id + secret returned once), rotate secrets
//! (revokes issued tokens), delete. Scopes mirror the public API:
//! products:read, orders:read.

use axum::extract::{Path, State};
use axum::Json;
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::marketplace_repo::{MarketplaceAppRow, MarketplaceRepo};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

const KNOWN_SCOPES: [&str; 2] = ["products:read", "orders:read"];

fn validate_scopes(scopes: &[String]) -> Result<(), CoreError> {
    if scopes.is_empty() {
        return Err(CoreError::BadRequest("scopes must not be empty".into()));
    }
    for s in scopes {
        if !KNOWN_SCOPES.contains(&s.as_str()) {
            return Err(CoreError::BadRequest(format!(
                "unknown scope '{s}' (allowed: {})",
                KNOWN_SCOPES.join(", ")
            )));
        }
    }
    Ok(())
}

fn generate_client_id() -> String {
    format!("mkt_{}", uuid::Uuid::new_v4().simple())
}

fn generate_secret() -> String {
    format!(
        "mktsec_{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

#[derive(Debug, Deserialize)]
pub struct CreateAppRequest {
    pub name: String,
    #[serde(default = "default_scopes")]
    pub scopes: Vec<String>,
}

fn default_scopes() -> Vec<String> {
    vec!["products:read".to_string()]
}

/// GET /api/v1/admin/marketplace/apps
pub async fn list_apps(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<MarketplaceAppRow>>>, CoreError> {
    let repo = MarketplaceRepo::new(state.pool().clone());
    let rows = repo
        .list_apps()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rows)))
}

/// POST /api/v1/admin/marketplace/apps
pub async fn create_app(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<CreateAppRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    if body.name.trim().is_empty() {
        return Err(CoreError::BadRequest("name is required".into()));
    }
    validate_scopes(&body.scopes)?;
    let client_id = generate_client_id();
    let secret = generate_secret();
    let secret_hash = crate::routes::integration_auth::sha256_hex(&secret);
    let repo = MarketplaceRepo::new(state.pool().clone());
    let row = repo
        .create_app(body.name.trim(), &client_id, &secret_hash, &body.scopes)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(json!({
        "id": row.id,
        "name": row.name,
        "client_id": row.client_id,
        // Shown once; only the hash is stored.
        "client_secret": secret,
        "scopes": row.scopes,
    }))))
}

/// POST /api/v1/admin/marketplace/apps/{id}/rotate — new secret,
/// revokes issued tokens.
pub async fn rotate_secret(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let secret = generate_secret();
    let hash = crate::routes::integration_auth::sha256_hex(&secret);
    let repo = MarketplaceRepo::new(state.pool().clone());
    let rotated = repo
        .rotate_secret(id, &hash)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !rotated {
        return Err(CoreError::BadRequest("app not found".into()));
    }
    Ok(Json(ApiResponse::ok(json!({ "id": id, "secret": secret }))))
}

/// DELETE /api/v1/admin/marketplace/apps/{id}
pub async fn delete_app(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let repo = MarketplaceRepo::new(state.pool().clone());
    let deleted = repo
        .delete_app(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !deleted {
        return Err(CoreError::BadRequest("app not found".into()));
    }
    Ok(Json(ApiResponse::ok(json!({ "deleted": true }))))
}
