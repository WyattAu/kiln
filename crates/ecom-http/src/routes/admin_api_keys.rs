//! Admin API-key management routes.
//!
//! The table, repo, and admin UI have existed since bd4872d with the
//! routes "pending" — this module completes the subsystem: hashed keys,
//! scope-bearing usage, and usage stats.

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::ApiResponse;
use ecom_core::CoreError;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::routes::auth::check_step_up;
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct ApiKeyResponse {
    pub id: String,
    pub key_prefix: String,
    pub name: String,
    pub permissions: Vec<String>,
    pub is_active: bool,
    pub last_used_at: Option<String>,
    pub expires_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateApiKeyRequest {
    pub name: String,
    pub permissions: Option<Vec<String>>,
    pub expires_in_days: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct CreatedApiKeyResponse {
    pub key: ApiKeyResponse,
    /// The full key — returned exactly once; only a hash is stored.
    pub secret: String,
}

#[derive(Debug, Serialize)]
#[allow(clippy::struct_field_names)]
pub struct ApiKeyUsageResponse {
    pub total_requests_24h: i64,
    pub error_requests_24h: i64,
    pub avg_response_ms_24h: i32,
}

fn to_response(row: &ecom_db::repositories::api_key_repo::ApiKeyRow) -> ApiKeyResponse {
    ApiKeyResponse {
        id: row.id.to_string(),
        key_prefix: row.key_prefix.clone(),
        name: row.name.clone(),
        permissions: row.permissions.clone(),
        is_active: row.is_active,
        last_used_at: row.last_used_at.map(|t| t.to_rfc3339()),
        expires_at: row.expires_at.map(|t| t.to_rfc3339()),
        created_at: row.created_at.to_rfc3339(),
    }
}

/// `GET /admin/api-keys` — list all keys (never returns secrets).
pub async fn list(
    State(state): State<AppState>,
    _auth: RequireAdminOrManager,
) -> Result<Json<ApiResponse<Vec<ApiKeyResponse>>>, CoreError> {
    let rows = state.api_keys().list().await?;
    Ok(Json(ApiResponse::ok(
        rows.iter().map(to_response).collect(),
    )))
}

/// `POST /admin/api-keys` — create a key. Step-up protected.
pub async fn create(
    State(state): State<AppState>,
    auth: RequireAdminOrManager,
    headers: axum::http::HeaderMap,
    Json(body): Json<CreateApiKeyRequest>,
) -> Result<Json<ApiResponse<CreatedApiKeyResponse>>, CoreError> {
    check_step_up(&state, &auth.0, &headers, ecom_auth::OP_API_KEY_CREATE)?;

    if body.name.trim().is_empty() {
        return Err(CoreError::BadRequest("Name is required".into()));
    }
    let expires_at = body
        .expires_in_days
        .filter(|d| *d > 0)
        .map(|d| chrono::Utc::now() + chrono::Duration::days(d));
    let input = ecom_db::repositories::api_key_repo::CreateApiKey {
        name: body.name.trim().to_string(),
        permissions: body.permissions,
        expires_at,
    };
    let user_id: Uuid = auth
        .0
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let (row, secret) = state
        .api_keys()
        .create(&input, Some(user_id), expires_at)
        .await?;
    tracing::info!(key_id = %row.id, user_id = %user_id, "api key created");
    Ok(Json(ApiResponse::ok(CreatedApiKeyResponse {
        key: to_response(&row),
        secret,
    })))
}

/// `DELETE /admin/api-keys/{id}` — revoke (soft) then delete.
pub async fn delete(
    State(state): State<AppState>,
    auth: RequireAdminOrManager,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let _ = &auth;
    state.api_keys().revoke(id).await?;
    state.api_keys().delete(id).await?;
    tracing::info!(key_id = %id, "api key deleted");
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "message": "API key deleted" }),
    )))
}

/// `GET /admin/api-keys/{id}/usage` — 24h usage stats.
pub async fn usage(
    State(state): State<AppState>,
    _auth: RequireAdminOrManager,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<ApiKeyUsageResponse>>, CoreError> {
    let usage = state.api_keys().usage_stats(id).await?;
    #[allow(clippy::struct_field_names)]
    let resp = ApiKeyUsageResponse {
        total_requests_24h: usage.total_requests,
        error_requests_24h: usage.error_requests,
        avg_response_ms_24h: usage.avg_response_ms,
    };
    Ok(Json(ApiResponse::ok(resp)))
}
