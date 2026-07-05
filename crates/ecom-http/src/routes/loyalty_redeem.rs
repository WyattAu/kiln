//! Loyalty redemption endpoint — allows customers to redeem points at checkout.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::State;
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::AuthUser;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct RedeemRequest {
    pub points: i32,
}

#[derive(Debug, Serialize)]
pub struct RedeemResponse {
    pub points_redeemed: i32,
    pub discount_pence: i64,
    pub remaining_balance: i32,
    pub new_total: Option<String>,
}

/// POST /api/v1/loyalty/redeem
///
/// Redeem loyalty points for a discount on the current cart.
/// 100 points = £1.00 discount.
pub async fn redeem_points(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<RedeemRequest>,
) -> Result<Json<ApiResponse<RedeemResponse>>, CoreError> {
    let user_id = parse_user_id(&auth)?;

    if body.points < 100 {
        return Err(CoreError::BadRequest(
            "Minimum redemption is 100 points (£1.00)".into(),
        ));
    }

    // Check balance
    let account = state.loyalty_repo().get_or_create(user_id).await?;

    if account.points_balance < body.points {
        return Err(CoreError::BadRequest(format!(
            "Insufficient points. You have {} points, tried to redeem {}.",
            account.points_balance, body.points
        )));
    }

    // Redeem (deduct from balance)
    let tx = state
        .loyalty_repo()
        .redeem(user_id, body.points, None)
        .await?;

    let discount_pence = i64::from(body.points / 100);

    tracing::info!(
        user_id = %user_id,
        points = body.points,
        discount_pence,
        "Loyalty points redeemed at checkout"
    );

    Ok(Json(ApiResponse::ok(RedeemResponse {
        points_redeemed: body.points,
        discount_pence,
        remaining_balance: tx.balance_after,
        new_total: None,
    })))
}

fn parse_user_id(auth: &AuthUser) -> Result<Uuid, CoreError> {
    Uuid::parse_str(&auth.user_id).map_err(|_| CoreError::BadRequest("Invalid user ID".into()))
}
