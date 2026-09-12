//! Loyalty program routes (customer-authenticated).
//!
//! - `GET /api/v1/loyalty/balance` — current points + tier.
//! - `GET /api/v1/loyalty/history` — transaction history.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::loyalty_repo::{LoyaltyAccountRow, LoyaltyTxRow};
use serde::Serialize;
use uuid::Uuid;

use crate::middleware::auth::AuthUser;
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct LoyaltyBalanceResponse {
    #[serde(flatten)]
    pub account: LoyaltyAccountRow,
    /// Estimated monetary value of current balance (100 points = £1).
    pub cash_value: f64,
    /// Tier multiplier + next-tier progress (Wave F5).
    pub progress: serde_json::Value,
}

/// GET /api/v1/loyalty/balance
pub async fn get_balance(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<LoyaltyBalanceResponse>>, CoreError> {
    let user_id = parse_user_id(&auth)?;
    let account = state.loyalty_repo().get_or_create(user_id).await?;
    let cash_value = f64::from(account.points_balance) / 100.0;
    let progress = tier_progress(&account);

    Ok(Json(ApiResponse::ok(LoyaltyBalanceResponse {
        account,
        cash_value,
        progress,
    })))
}

/// GET /api/v1/loyalty/history
pub async fn get_history(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<LoyaltyTxRow>>>, CoreError> {
    let user_id = parse_user_id(&auth)?;
    let transactions = state.loyalty_repo().list_transactions(user_id, 50).await?;
    Ok(Json(ApiResponse::ok(transactions)))
}

fn parse_user_id(auth: &AuthUser) -> Result<Uuid, CoreError> {
    Uuid::parse_str(&auth.user_id).map_err(|_| CoreError::BadRequest("Invalid user ID".into()))
}

// ── Rewards catalog + vouchers (Wave F5) ───────────────────────────

/// `GET /api/v1/loyalty/rewards` — claimable catalog.
pub async fn get_rewards(
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<ecom_db::repositories::loyalty_repo::RewardRow>>>, CoreError> {
    let rewards = state.loyalty_repo().list_rewards().await?;
    Ok(Json(ApiResponse::ok(rewards)))
}

/// `POST /api/v1/loyalty/rewards/{id}/claim` — spend points, issue a
/// single-use voucher.
pub async fn claim_reward(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let user_id = parse_user_id(&auth)?;
    let voucher = state
        .loyalty_repo()
        .claim_reward(user_id, id)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Protocol(msg) => CoreError::BadRequest(msg.clone()),
            _ => CoreError::Internal(e.into()),
        })?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "code": voucher.code,
        "kind": voucher.kind,
        "value_pence": voucher.value_pence,
        "expires_at": voucher.expires_at.to_rfc3339(),
    }))))
}

/// `GET /api/v1/loyalty/vouchers` — the caller's vouchers.
pub async fn get_vouchers(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<ecom_db::repositories::loyalty_repo::VoucherRow>>>, CoreError> {
    let user_id = parse_user_id(&auth)?;
    let vouchers = state.loyalty_repo().list_vouchers(user_id).await?;
    Ok(Json(ApiResponse::ok(vouchers)))
}

/// Lifetime-points ladder — must mirror the tier CASE in
/// `loyalty_repo::award_for_order`.
const TIER_THRESHOLDS: [(&str, i32); 4] = [
    ("bronze", 0),
    ("silver", 1_000),
    ("gold", 5_000),
    ("platinum", 10_000),
];

/// Progress toward the next tier for the balance response.
fn tier_progress(account: &LoyaltyAccountRow) -> serde_json::Value {
    let idx = TIER_THRESHOLDS
        .iter()
        .position(|(name, _)| *name == account.tier)
        .unwrap_or(0);
    let (next_name, next_at) = TIER_THRESHOLDS
        .get(idx + 1)
        .copied()
        .unwrap_or(("platinum", 10_000));
    serde_json::json!({
        "multiplier": ecom_db::repositories::loyalty_repo::LoyaltyRepo::tier_multiplier(&account.tier),
        "next_tier": next_name,
        "points_to_next_tier": (next_at - account.lifetime_points).max(0),
    })
}
