//! Revolut payment-link endpoints.
//!
//! `POST /api/v1/revolut/payment/create` — validates a pending order and
//! returns the merchant payment link with the order reference and amount.
//! The customer pays via the Revolut app/web; confirmation is manual
//! (admin verifies in the Revolut dashboard).
//!
//! `POST /api/v1/revolut/payment/notify` — customer flags "I've paid";
//! raises a flag + Telegram ping. Never marks the order paid.
//!
//! Country gating: Revolut is available for ALL countries EXCEPT GB
//! (Fena is the UK rail) and the Wallid EUR6 (BE/FR/IE/NL/PT/ES — Wallid
//! is their EUR rail). See `orders.rs::validate_order_request`.

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use chrono::Utc;
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::AppState;

/// Request body for payment creation — the order's secure token.
#[derive(Debug, Deserialize)]
pub struct RevolutCreateRequest {
    pub token: Uuid,
}

/// Response with the Revolut payment details.
#[derive(Debug, Serialize)]
pub struct RevolutCreateResponse {
    pub payment_link: String,
    pub reference: String,
    pub amount: String,
    pub currency: String,
    pub order_number: String,
    pub expires_at: String,
}

/// POST /api/v1/revolut/payment/create
///
/// Returns the merchant's Revolut payment link with the order amount and
/// a unique reference code. The customer opens this link, pays in their
/// Revolut app (any currency Revolut supports), and the admin confirms
/// after verifying the funds.
pub async fn create_payment(
    State(state): State<AppState>,
    Json(body): Json<RevolutCreateRequest>,
) -> Result<Json<ApiResponse<RevolutCreateResponse>>, CoreError> {
    // Check configuration directly (bypasses FeatureFlags — the payment
    // link being set IS the availability signal, consistent with how the
    // frontend gates the provider via tenant config)
    let brand = state.brand_config();
    if brand.server.revolut_payment_link.is_empty() {
        return Err(CoreError::NotFound("Payment method not available".into()));
    }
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

    if order.payment_method != "revolut" {
        return Err(CoreError::Conflict(format!(
            "Order payment method is {} (expected revolut)",
            order.payment_method
        )));
    }

    let brand = state.brand_config();
    let payment_link = brand.server.revolut_payment_link.clone();
    if payment_link.is_empty() {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "Revolut payments are not configured"
        )));
    }

    // Reference: the order number is the unique identifier the admin
    // matches in the Revolut dashboard.
    let reference = order.order_number.clone();
    let amount = order.display_total.to_string();
    let currency = order.display_currency.clone();

    Ok(Json(ApiResponse::ok(RevolutCreateResponse {
        payment_link,
        reference,
        amount,
        currency,
        order_number: order.order_number,
        expires_at: (Utc::now() + chrono::Duration::hours(48)).to_rfc3339(),
    })))
}

/// Request body for the customer's payment notification.
#[derive(Debug, Deserialize)]
pub struct RevolutNotifyRequest {
    pub token: Uuid,
}

/// Response confirming the notification was recorded.
#[derive(Debug, Serialize)]
pub struct RevolutNotifyResponse {
    pub reported: bool,
    pub already_reported: bool,
}

/// POST /api/v1/revolut/payment/notify
///
/// Customer clicks "I've sent the payment" on the Revolut payment page.
/// Same auth model as wire transfer: the secure order token proves they
/// hold the link. Only raises a flag + Telegram ping — the admin confirms
/// after verifying in the Revolut dashboard.
pub async fn notify_payment(
    State(state): State<AppState>,
    _headers: HeaderMap,
    Json(body): Json<RevolutNotifyRequest>,
) -> Result<Json<ApiResponse<RevolutNotifyResponse>>, CoreError> {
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

    // Reuse the wire-reported flag (same semantics: "customer says they paid").
    let newly_reported = repo
        .mark_wire_payment_reported(order.id, Utc::now())
        .await?;

    if newly_reported {
        let brand = state.brand_config();
        if !brand.server.telegram_bot_token.is_empty() && !brand.server.telegram_chat_id.is_empty()
        {
            let message = format!(
                "*💳 Revolut payment reported*\n\n*Order:* `{}`\n*Amount:* {} {}\n\nCheck the Revolut dashboard and confirm the payment in the admin panel.",
                order.order_number,
                order.display_total,
                order.display_currency.clone()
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
                    "revolut notify: Telegram ping failed"
                );
            }
        }
    }

    Ok(Json(ApiResponse::ok(RevolutNotifyResponse {
        reported: true,
        already_reported: !newly_reported,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_response_first_report() {
        let r = RevolutNotifyResponse {
            reported: true,
            already_reported: false,
        };
        assert!(r.reported);
        assert!(!r.already_reported);
    }

    #[test]
    fn notify_response_repeat_is_noop() {
        let r = RevolutNotifyResponse {
            reported: true,
            already_reported: true,
        };
        assert!(r.reported);
        assert!(r.already_reported);
    }
}
