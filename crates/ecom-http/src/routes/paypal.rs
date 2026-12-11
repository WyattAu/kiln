//! PayPal payment routes.
//!
//! - `POST /api/v1/payments/paypal/create-order` — create PayPal order.
//! - `POST /api/v1/payments/paypal/capture` — capture approved payment.
//! - `POST /api/v1/payments/paypal/webhook` — PayPal webhook handler.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::State;
use ecom_core::order_status::OrderStatus;
use ecom_core::{ApiResponse, CoreError};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::AppState;

const SANDBOX_BASE: &str = "https://api-m.sandbox.paypal.com";
const LIVE_BASE: &str = "https://api-m.paypal.com";

#[derive(Debug, Deserialize)]
pub struct CreatePayPalOrderRequest {
    pub token: Uuid,
}

#[derive(Debug, Serialize)]
pub struct CreatePayPalOrderResponse {
    pub paypal_order_id: String,
    pub approval_url: String,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct CaptureRequest {
    pub paypal_order_id: String,
    pub order_token: Uuid,
}

/// POST /api/v1/payments/paypal/create-order
pub async fn create_order(
    State(state): State<AppState>,
    Json(body): Json<CreatePayPalOrderRequest>,
) -> Result<Json<ApiResponse<CreatePayPalOrderResponse>>, CoreError> {
    // Feature-flag guard — 404 if PayPal is disabled
    crate::payment_guard::require_provider(&state, "paypal")?;

    let config = state.config();
    if config.paypal_client_id.is_empty() {
        return Err(CoreError::BadRequest(
            "PayPal is not configured. Set PAYPAL_CLIENT_ID.".into(),
        ));
    }

    // Look up the order
    let order = state
        .order_repo()
        .find_by_token(body.token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if order.status != "pending_payment" {
        return Err(CoreError::BadRequest(
            "Order is not awaiting payment".into(),
        ));
    }

    let amount_pence: i64 = (order.total * Decimal::from(100))
        .to_i64()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Failed to convert amount")))?;
    let amount_gbp = format!("{:.2}", order.total);

    let api_base = paypal_api_base(config);

    // Get access token
    let access_token = get_access_token(
        api_base,
        &config.paypal_client_id,
        &config.paypal_client_secret,
    )
    .await?;

    // Create PayPal order
    let client = crate::http_client::build_http_client();
    let resp = client
        .post(format!("{api_base}/v2/checkout/orders"))
        .bearer_auth(&access_token)
        .json(&serde_json::json!({
            "intent": "CAPTURE",
            "purchase_units": [{
                "reference_id": order.order_number,
                "amount": {
                    "currency_code": "GBP",
                    "value": amount_gbp,
                },
                "description": format!("Order {}", order.order_number),
            }],
        }))
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("PayPal API error: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        tracing::error!(status = %status, body = %body_text, "PayPal create order failed");
        return Err(CoreError::Internal(anyhow::anyhow!(
            "PayPal returned {status}"
        )));
    }

    let pp_order: serde_json::Value = resp.json().await.map_err(|e| {
        CoreError::Internal(anyhow::anyhow!("Failed to parse PayPal response: {e}"))
    })?;

    let paypal_order_id = pp_order["id"]
        .as_str()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Missing PayPal order ID")))?
        .to_string();

    // Find the approval URL
    let approval_url = pp_order["links"]
        .as_array()
        .and_then(|links| {
            links
                .iter()
                .find(|l| l["rel"].as_str() == Some("approve"))
                .and_then(|l| l["href"].as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();

    // Store in database
    state
        .paypal_repo()
        .create(order.id, &paypal_order_id, amount_pence, "gbp")
        .await?;

    tracing::info!(
        order_id = %order.id,
        paypal_order_id = %paypal_order_id,
        "PayPal order created"
    );

    Ok(Json(ApiResponse::ok(CreatePayPalOrderResponse {
        paypal_order_id,
        approval_url,
    })))
}

/// POST /api/v1/payments/paypal/capture
pub async fn capture_order(
    State(state): State<AppState>,
    Json(body): Json<CaptureRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let config = state.config();
    let api_base = paypal_api_base(config);

    let access_token = get_access_token(
        api_base,
        &config.paypal_client_id,
        &config.paypal_client_secret,
    )
    .await?;

    // Capture the payment
    let client = crate::http_client::build_http_client();
    let resp = client
        .post(format!(
            "{api_base}/v2/checkout/orders/{}/capture",
            body.paypal_order_id
        ))
        .bearer_auth(&access_token)
        .header("Content-Type", "application/json")
        .body("{}")
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("PayPal capture error: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        tracing::error!(status = %status, body = %body_text, "PayPal capture failed");
        return Err(CoreError::BadRequest(format!(
            "PayPal capture failed: {status}"
        )));
    }

    let capture_result: serde_json::Value = resp.json().await.map_err(|e| {
        CoreError::Internal(anyhow::anyhow!("Failed to parse capture response: {e}"))
    })?;

    let capture_id = capture_result["purchase_units"][0]["payments"]["captures"][0]["id"]
        .as_str()
        .unwrap_or("");
    let payer_email = capture_result["payer"]["email_address"].as_str();
    // PayPal sends the payer name either whole (`name`) or split
    // (`given_name` + `surname`). The split form is built owned and bound
    // outside the closure, so neither branch can leak it.
    let combined_name = match (
        capture_result["payer"]["name"]["given_name"].as_str(),
        capture_result["payer"]["name"]["surname"].as_str(),
    ) {
        (Some(given), Some(surname)) => Some(format!("{given} {surname}")),
        _ => None,
    };
    let payer_name = capture_result["payer"]["name"]
        .as_str()
        .or(combined_name.as_deref());

    // Update database
    let _ = state
        .paypal_repo()
        .mark_captured(&body.paypal_order_id, capture_id, payer_email, payer_name)
        .await;

    // Mark order as paid
    if let Some(payment) = state
        .paypal_repo()
        .find_by_paypal_id(&body.paypal_order_id)
        .await?
    {
        // Lifecycle-checked: a captured PayPal payment on an order that
        // already moved on must not drag it backward to `paid`.
        match state
            .order_repo()
            .update_status_checked(payment.order_id, OrderStatus::Paid)
            .await
        {
            Ok(true) => {
                tracing::info!(order_id = %payment.order_id, "PayPal payment captured — order marked paid");
            }
            Ok(false) => {
                tracing::warn!(
                    order_id = %payment.order_id,
                    "PayPal capture refused by the order lifecycle — order already moved on; skipping paid-marking"
                );
                return Ok(Json(ApiResponse::ok(serde_json::json!({
                    "status": "skipped",
                    "reason": "order lifecycle refused the transition",
                }))));
            }
            Err(e) => {
                tracing::error!(error = %e, order_id = %payment.order_id, "PayPal paid-marking failed");
                return Err(CoreError::Internal(e.into()));
            }
        }

        // Send invoice (idempotent)
        if let Err(e) = crate::invoice::send_invoice_for_order(&state, payment.order_id).await {
            tracing::warn!(error = %e, "Failed to send invoice after PayPal capture");
        }
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "status": "captured",
        "capture_id": capture_id,
    }))))
}

// ── Helpers ────────────────────────────────────────────────────────

fn paypal_api_base(config: &crate::config::Config) -> &str {
    if config.paypal_environment == "sandbox" {
        SANDBOX_BASE
    } else {
        LIVE_BASE
    }
}

async fn get_access_token(
    api_base: &str,
    client_id: &str,
    client_secret: &str,
) -> Result<String, CoreError> {
    let client = crate::http_client::build_http_client();
    let resp = client
        .post(format!("{api_base}/v1/oauth2/token"))
        .basic_auth(client_id, Some(client_secret))
        .form(&[("grant_type", "client_credentials")])
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("PayPal auth error: {e}")))?;

    if !resp.status().is_success() {
        return Err(CoreError::Internal(anyhow::anyhow!("PayPal auth failed")));
    }

    let token_data: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Failed to parse auth response: {e}")))?;

    token_data["access_token"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Missing access token")))
}
