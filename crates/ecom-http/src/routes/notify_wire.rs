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

    assert_awaiting_payment(&order.status)?;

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

    Ok(Json(ApiResponse::ok(notify_response(newly_reported))))
}

/// Guards that an order is still awaiting payment.
///
/// Wire transfers may only be reported while the order is `pending_payment`;
/// any other status (`paid`, `cancelled`, `refunded`, …) is rejected with a
/// [`CoreError::Conflict`] so the flag can never be raised retroactively on a
/// completed or dead order.
fn assert_awaiting_payment(status: &str) -> Result<(), CoreError> {
    if status != "pending_payment" {
        return Err(CoreError::Conflict(format!(
            "Order is not awaiting payment (status: {status})"
        )));
    }
    Ok(())
}

/// Builds the idempotent response for a wire-transfer report.
///
/// A second click on "Transfer Complete" is a no-op on the database
/// (`newly_reported = false`) but still succeeds with `already_reported`
/// set, so the customer's button can safely be re-pressed without an error
/// or a duplicate Telegram ping.
const fn notify_response(newly_reported: bool) -> WireNotifyResponse {
    WireNotifyResponse {
        reported: true,
        already_reported: !newly_reported,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_accepts_pending_payment() {
        assert!(assert_awaiting_payment("pending_payment").is_ok());
    }

    #[test]
    fn guard_rejects_paid_order() {
        let err = assert_awaiting_payment("paid").unwrap_err();
        assert!(
            matches!(err, CoreError::Conflict(msg) if msg.contains("not awaiting payment")),
            "expected Conflict for a paid order"
        );
    }

    #[test]
    fn guard_rejects_cancelled_order() {
        let err = assert_awaiting_payment("cancelled").unwrap_err();
        assert!(
            matches!(err, CoreError::Conflict(msg) if msg.contains("not awaiting payment")),
            "expected Conflict for a cancelled order"
        );
    }

    #[test]
    fn guard_rejects_refunded_order() {
        let err = assert_awaiting_payment("refunded").unwrap_err();
        assert!(
            matches!(err, CoreError::Conflict(msg) if msg.contains("not awaiting payment")),
            "expected Conflict for a refunded order"
        );
    }

    #[test]
    fn guard_rejects_shipped_order() {
        let err = assert_awaiting_payment("shipped").unwrap_err();
        assert!(
            matches!(err, CoreError::Conflict(msg) if msg.contains("not awaiting payment")),
            "expected Conflict for a shipped order"
        );
    }

    #[test]
    fn first_report_is_flagged_as_new() {
        let resp = notify_response(true);
        assert!(resp.reported, "report should always succeed");
        assert!(!resp.already_reported, "first report is not a repeat");
    }

    #[test]
    fn repeated_report_is_an_idempotent_noop() {
        let resp = notify_response(false);
        assert!(resp.reported, "re-press should still succeed (HTTP 200)");
        assert!(
            resp.already_reported,
            "repeat report must be flagged as already reported"
        );
    }
}
