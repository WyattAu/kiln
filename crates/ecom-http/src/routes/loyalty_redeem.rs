//! Loyalty redemption endpoint — converts points into a single-use checkout
//! voucher code.
//!
//! Flow: points are deducted immediately and a `fixed_amount` promo code is
//! minted (100 pts = £1). The code flows through the EXISTING promo pipeline
//! (`/orders/validate-promo` → checkout promo field → `promo_code_usages`
//! single-use enforcement), so no order-pipeline changes are needed. The
//! trade-off of deduct-at-redeem: an unused voucher expires after 90 days —
//! the response carries `valid_until` and the account UI surfaces it; support
//! can restore expired-but-unused vouchers manually.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::State;
use chrono::{Duration, Utc};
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
    /// Single-use voucher code (`PTS-XXXXXXXX`, £`discount_pence`/100 off).
    pub code: String,
    /// RFC 3339 expiry of the voucher.
    pub valid_until: String,
}

/// Voucher validity window after redemption.
const VOUCHER_VALIDITY_DAYS: i64 = 90;

/// Mint a unique `PTS-XXXXXXXX` code. 16^8 (~4B) space with a 5-attempt
/// retry on the (astronomically unlikely) unique-violation.
fn new_voucher_code() -> String {
    format!(
        "PTS-{}",
        &Uuid::new_v4().simple().to_string()[..8].to_uppercase()
    )
}

/// POST /api/v1/loyalty/redeem
///
/// Redeem loyalty points for a single-use voucher code. 100 points = £1.00.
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
    let voucher_value = rust_decimal::Decimal::new(discount_pence, 2);
    let valid_until = Utc::now() + Duration::days(VOUCHER_VALIDITY_DAYS);

    // Mint the single-use voucher through the standard promo pipeline.
    let mut code = new_voucher_code();
    for _ in 0..5 {
        match state
            .promo_repo()
            .create(ecom_db::repositories::promo_repo::CreatePromoCode {
                code: code.clone(),
                description: Some(format!("loyalty redemption (user {user_id})")),
                discount_type: "fixed_amount".into(),
                discount_value: voucher_value,
                min_order_amount: None,
                max_discount_amount: None,
                max_uses: Some(1),
                max_uses_per_customer: Some(1),
                valid_from: None,
                valid_until: Some(valid_until),
                is_active: true,
                applicable_category: None,
                target_sku: None,
            })
            .await
        {
            Ok(_) => break,
            Err(e)
                if e.as_database_error()
                    .is_some_and(sqlx::error::DatabaseError::is_unique_violation) =>
            {
                code = new_voucher_code();
            }
            Err(e) => {
                // Refund the points — never let a mint failure eat a balance.
                // `redeem` with negative points credits the balance back
                // (balance check passes trivially; the tx row records the
                // positive credit and a 'redemption' reason).
                if let Err(refund_err) = state
                    .loyalty_repo()
                    .redeem(user_id, -body.points, None)
                    .await
                {
                    tracing::error!(
                        user_id = %user_id,
                        points = body.points,
                        error = %refund_err,
                        "voucher mint failed AND point refund failed — manual restore required"
                    );
                }
                return Err(e.into());
            }
        }
    }

    tracing::info!(
        user_id = %user_id,
        points = body.points,
        discount_pence,
        code = %code,
        "Loyalty points redeemed for voucher"
    );

    Ok(Json(ApiResponse::ok(RedeemResponse {
        points_redeemed: body.points,
        discount_pence,
        remaining_balance: tx.balance_after,
        new_total: None,
        code,
        valid_until: valid_until.to_rfc3339(),
    })))
}

fn parse_user_id(auth: &AuthUser) -> Result<Uuid, CoreError> {
    Uuid::parse_str(&auth.user_id).map_err(|_| CoreError::BadRequest("Invalid user ID".into()))
}
