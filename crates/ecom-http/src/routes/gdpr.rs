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
const ERASURE_RATE_LIMIT_DURATION: Duration = Duration::from_hours(1);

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
    let user_ids = state.user_repo().find_ids_by_email(email).await?;
    let orders = repo.list_orders_by_email(email).await?;
    let addresses = repo.list_addresses_by_user_email(email).await?;
    // Art. 15/20 completeness: the historic export (orders + addresses)
    // omitted most categories of personal data the platform holds.
    let first = user_ids.first();
    let empty = serde_json::json!([]);
    let (sessions, login_attempts, email_changes, credit, reviews, wishlist) =
        if let Some(uid) = first {
            (
                repo.list_sessions_by_user(*uid).await?,
                repo.list_login_attempts_by_user(*uid).await?,
                repo.list_email_changes_by_user(*uid).await?,
                repo.list_credit_by_user(*uid).await?,
                repo.list_reviews_by_user(*uid).await?,
                repo.list_wishlist_by_user(*uid).await?,
            )
        } else {
            (
                empty.clone(),
                empty.clone(),
                empty.clone(),
                empty.clone(),
                empty.clone(),
                empty,
            )
        };
    let email_log = repo.list_email_log_by_email(email).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "email": email,
        "orders": orders,
        "addresses": addresses,
        "auth_sessions": sessions,
        "login_attempts": login_attempts,
        "email_changes": email_changes,
        "store_credit_ledger": credit,
        "reviews": reviews,
        "wishlist": wishlist,
        "email_log": email_log,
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
    ERASURE_RATE_LIMIT.retain(|_, t| t.elapsed() < ERASURE_RATE_LIMIT_DURATION);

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

    // Anonymize the transactional email log (plaintext recipient + full
    // invoice HTML were previously retained forever, outside erasure).
    let n = gdpr_repo.anonymize_email_log_by_email(email).await?;
    if n > 0 {
        tracing::info!(count = n, "email_log entries anonymized on erasure");
    }

    // Identity-adjacent stores the first erasure pass missed: sessions
    // (UA/IP), MFA factors (secrets/credentials), login attempts (IPs),
    // visitor↔customer stitching, and consent-receipt email evidence.
    for user_id in &user_ids {
        gdpr_repo.delete_auth_sessions_by_user(*user_id).await?;
        gdpr_repo.delete_mfa_factors_by_user(*user_id).await?;
        gdpr_repo.delete_login_attempts_by_user(*user_id).await?;
        gdpr_repo.delete_identity_links_by_user(*user_id).await?;
    }
    // Consent receipts are retained as legal evidence; the direct
    // identifier inside them is pseudonymized (salted SHA-256).
    let receipt_hash = {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(email.as_bytes());
        h.update(
            std::env::var("MFA_SECRET")
                .unwrap_or_else(|_| "gdpr-salt".to_string())
                .as_bytes(),
        );
        format!("pseudonym-{}", &hex::encode(h.finalize())[..32])
    };
    gdpr_repo
        .pseudonymize_consent_receipts(email, &receipt_hash)
        .await?;

    // Durable audit trail: subject is pseudonymized, so the record survives
    // the erasure it describes.
    let audit_hash = receipt_hash.clone();
    gdpr_repo
        .record_gdpr_audit(
            &audit_hash,
            "erasure",
            "gdpr:endpoint",
            serde_json::json!({
                "users": user_ids.len(),
                "email_log_entries": n,
                "orders_anonymized_as": anonymized_email,
            }),
        )
        .await?;

    tracing::info!(email_hash = %audit_hash, "GDPR erasure request processed");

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
    auth: RequireAdmin,
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ErasureRequest>,
) -> Result<(StatusCode, Json<ApiResponse<serde_json::Value>>), CoreError> {
    // Irreversible data destruction: re-authenticate (sudo mode).
    crate::routes::auth::check_step_up(&state, &auth.0, &headers, ecom_auth::OP_GDPR_ERASURE)?;
    request_erasure_inner(&state, &body.email, &headers).await
}

/// POST /api/v1/account/erasure - Request erasure of current user's data
///
/// Irreversible: requires step-up elevation (sudo mode), so a stolen
/// session token alone cannot destroy the account.
pub async fn self_erasure(
    auth: AuthUser,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<ApiResponse<serde_json::Value>>), CoreError> {
    crate::routes::auth::check_step_up(&state, &auth, &headers, ecom_auth::OP_GDPR_ERASURE)?;
    let email = auth.email.clone();
    request_erasure_inner(&state, &email, &headers).await
}
