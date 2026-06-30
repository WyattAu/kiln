use std::net::IpAddr;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use dashmap::DashMap;
use ecom_core::{ApiResponse, CoreError};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::middleware::auth::{AuthUser, RequireAdmin};
use crate::state::AppState;

/// Per-IP rate limiter for the erasure endpoint: 1 request per hour.
static ERASURE_RATE_LIMIT: LazyLock<DashMap<String, Instant>> = LazyLock::new(DashMap::new);
const ERASURE_RATE_LIMIT_DURATION: Duration = Duration::from_secs(3600);

pub async fn order_history(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(email): Path<String>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.gdpr_repo();
    let rows = repo.list_order_history_by_email(&email).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({"orders": rows}))))
}

async fn data_export_inner(
    state: &AppState,
    email: &str,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.gdpr_repo();
    let orders = repo.list_orders_by_email(email).await?;
    let addresses = repo.list_addresses_by_user_email(email).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "email": email,
        "orders": orders,
        "addresses": addresses,
    }))))
}

pub async fn data_export(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(email): Path<String>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    data_export_inner(&state, &email).await
}

/// GET /api/v1/account/export - Export current user's data
pub async fn self_export(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let email = auth.email.clone();
    data_export_inner(&state, &email).await
}

#[derive(Debug, Deserialize)]
pub struct ErasureRequest {
    pub email: String,
}

#[allow(clippy::too_many_lines)]
async fn request_erasure_inner(
    state: &AppState,
    email: &str,
    headers: &HeaderMap,
) -> Result<(StatusCode, Json<ApiResponse<serde_json::Value>>), CoreError> {
    // Extract client IP from x-forwarded-for or fall back to "unknown"
    let ip_key = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .and_then(|v| v.trim().parse::<IpAddr>().ok())
        .map_or_else(|| "unknown".to_string(), |ip| ip.to_string());
    if let Some(last_request) = ERASURE_RATE_LIMIT.get(&ip_key)
        && last_request.elapsed() < ERASURE_RATE_LIMIT_DURATION
    {
        let retry_after = ERASURE_RATE_LIMIT_DURATION
            .checked_sub(last_request.elapsed())
            .unwrap_or(Duration::ZERO);
        return Err(CoreError::BadRequest(format!(
            "Rate limit exceeded. Try again in {} seconds.",
            retry_after.as_secs()
        )));
    }
    ERASURE_RATE_LIMIT.insert(ip_key, Instant::now());

    let gdpr_repo = state.gdpr_repo();
    let user_repo = state.user_repo();

    // Deterministic hash of the email for anonymized replacement
    let hash = {
        let mut hasher = Sha256::new();
        hasher.update(email.as_bytes());
        let full = hex::encode(hasher.finalize());
        full[..16].to_string()
    };
    let anonymized_email = format!("redacted-{hash}@anonymized.local");

    // Anonymize orders
    gdpr_repo
        .anonymize_orders_by_email(&anonymized_email, email)
        .await?;

    // Find user IDs associated with this email
    let user_ids = user_repo.find_ids_by_email(email).await?;

    // Anonymize user accounts
    user_repo
        .anonymize_by_email(&anonymized_email, email)
        .await?;

    // Anonymize addresses linked to these users
    for user_id in &user_ids {
        gdpr_repo.anonymize_addresses_by_user(*user_id).await?;
    }

    // Delete refresh tokens for these users
    for user_id in &user_ids {
        gdpr_repo.delete_refresh_tokens_by_user(*user_id).await?;
    }

    // Anonymize audit log user references (keep the log entry, remove the link)
    for user_id in &user_ids {
        gdpr_repo.anonymize_audit_logs_by_user(*user_id).await?;
    }

    // Anonymize notification queue entries
    gdpr_repo
        .anonymize_notifications_by_email(&anonymized_email, email)
        .await?;

    tracing::info!(email = %email, "GDPR erasure request processed");

    Ok((
        StatusCode::ACCEPTED,
        Json(ApiResponse::ok(serde_json::json!({
            "message": "Your personal data has been anonymized.",
            "anonymized_email": anonymized_email,
        }))),
    ))
}

/// POST /api/v1/gdpr/erasure - GDPR right-to-erasure (right to be forgotten)
///
/// Anonymizes all personal data associated with the given email.
/// Returns 202 Accepted on success. Rate-limited to 1 request per hour per IP.
pub async fn request_erasure(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ErasureRequest>,
) -> Result<(StatusCode, Json<ApiResponse<serde_json::Value>>), CoreError> {
    request_erasure_inner(&state, &body.email, &headers).await
}

/// POST /api/v1/account/erasure - Request erasure of current user's data
pub async fn self_erasure(
    auth: AuthUser,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<ApiResponse<serde_json::Value>>), CoreError> {
    let email = auth.email.clone();
    request_erasure_inner(&state, &email, &headers).await
}
