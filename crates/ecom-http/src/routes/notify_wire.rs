//! Wire-transfer customer notification endpoint.
//!
//! `POST /api/v1/wire/notify` — a customer clicks "Transfer Complete" on
//! the wire payment page after sending their transfer. The secure order
//! token (same auth model as `GET /orders/{token}`) proves they hold the
//! order link. The endpoint only raises a flag and pings the business on
//! Telegram — it can never mark an order paid. Confirmation stays with the
//! admin after verifying the funds in the bank account.

use axum::Json;
use axum::extract::State;
use chrono::Utc;
use ecom_core::{ApiResponse, CoreError};
use serde::Deserialize;
use uuid::Uuid;

use crate::state::AppState;

/// Request body — the order's secure token from the wire payment link.
#[derive(Debug, Deserialize)]
pub struct WireNotifyRequest {
    pub token: Uuid,
}

#[derive(Debug, serde::Serialize)]
pub struct WireNotifyResponse {
    pub reported: bool,
    pub already_reported: bool,
}

/// POST /api/v1/wire/notify
pub async fn notify_wire_payment(
    State(state): State<AppState>,
    Json(body): Json<WireNotifyRequest>,
) -> Result<Json<ApiResponse<WireNotifyResponse>>, CoreError> {
    let repo = state.order_repo();

    let order = repo
        .find_by_token(body.token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if order.status != "pending_payment" {
        return Err(CoreError::Conflict(format!(
            "Order is not awaiting payment (status: {})",
            order.status
        )));
    }

    // Idempotent — a second click is a no-op but still reports 200 so the
    // customer's button can safely be re-pressed.
    let newly_reported = repo
        .mark_wire_payment_reported(order.id, Utc::now())
        .await?;

    if newly_reported {
        // Ping the business on Telegram: they'll check the bank account
        // and confirm the order in the admin panel.
        let brand = state.brand_config();
        if !brand.server.telegram_bot_token.is_empty() && !brand.server.telegram_chat_id.is_empty()
        {
            let message = format!(
                "*💰 Wire transfer reported*\n\n*Order:* `{}`\n*Amount:* {} {}\n\nCheck the bank account and confirm the payment in the admin panel.",
                order.order_number, order.display_total, order.display_currency
            );
            if let Err(e) = crate::services::telegram::send_telegram_notification(
                &brand.server.telegram_bot_token,
                &brand.server.telegram_chat_id,
                &message,
            )
            .await
            {
                tracing::warn!(
                    error = %e,
                    order_id = %order.id,
                    "wire notify: Telegram ping failed"
                );
            }
        }
    }

    Ok(Json(ApiResponse::ok(WireNotifyResponse {
        reported: true,
        already_reported: !newly_reported,
    })))
}
