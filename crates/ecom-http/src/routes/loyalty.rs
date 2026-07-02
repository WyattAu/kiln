//! Loyalty program routes (customer-authenticated).
//!
//! - `GET /api/v1/loyalty/balance` — current points + tier.
//! - `GET /api/v1/loyalty/history` — transaction history.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::State;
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
}

/// GET /api/v1/loyalty/balance
pub async fn get_balance(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<LoyaltyBalanceResponse>>, CoreError> {
    let user_id = parse_user_id(&auth)?;
    let account = state.loyalty_repo().get_or_create(user_id).await?;
    let cash_value = f64::from(account.points_balance) / 100.0;

    Ok(Json(ApiResponse::ok(LoyaltyBalanceResponse {
        account,
        cash_value,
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
