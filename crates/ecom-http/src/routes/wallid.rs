//! Wallid open banking payment routes.
//!
//! - `POST /api/v1/wallid/create-payment` — create a Wallid payment session.
//! - `POST /api/v1/wallid/webhook` — Wallid webhook handler.
//! - `GET  /api/v1/wallid/status/{order_id}` — payment status.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use ecom_core::{ApiResponse, CoreError};
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct CreatePaymentRequest {
    pub order_id: Uuid,
}

#[derive(Debug, Serialize)]
pub struct CreatePaymentResponse {
    pub checkout_url: String,
    pub wallid_payment_id: Option<String>,
    pub amount: i64,
    pub status: String,
}

/// POST /api/v1/wallid/create-payment
pub async fn create_payment(
    State(state): State<AppState>,
    Json(body): Json<CreatePaymentRequest>,
) -> Result<Json<ApiResponse<CreatePaymentResponse>>, CoreError> {
    // Feature-flag guard
    crate::payment_guard::require_provider(&state, "wallid")?;

    let config = state.config();

    // Look up the order
    let order = state
        .order_repo()
        .find_by_id(body.order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if order.status != "pending_payment" {
        return Err(CoreError::BadRequest(
            "Order is not awaiting payment".into(),
        ));
    }

    let amount_pence: i64 = (order.total * rust_decimal::Decimal::from(100))
        .to_i64()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Failed to convert amount")))?;

    let (wallid_payment_id, checkout_url) = if config.wallid_api_key.is_empty() {
        // Fallback: no API key configured
        tracing::warn!("Wallid API key not set — returning placeholder checkout URL");
        (
            None,
            format!(
                "{}/pay?amount={amount_pence}&ref={}",
                config.public_base_url, order.order_number
            ),
        )
    } else {
        // Real Wallid API call
        let client = crate::http_client::build_http_client();
        let api_url = format!("{}/payments", config.wallid_api_base);

        let resp = client
            .post(&api_url)
            .bearer_auth(&config.wallid_api_key)
            .json(&serde_json::json!({
                "amount": amount_pence,
                "currency": "GBP",
                "reference": order.order_number,
                "redirect_url": format!("{}/payment/wallid/complete", config.public_base_url),
                "webhook_url": format!("{}/api/v1/wallid/webhook", config.public_base_url),
            }))
            .send()
            .await
            .map_err(|e| CoreError::Internal(anyhow::anyhow!("Wallid API error: {e}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body_text = resp.text().await.unwrap_or_default();
            tracing::error!(status = %status, body = %body_text, "Wallid API error");

            // Map upstream errors to appropriate client responses
            return match status.as_u16() {
                401 | 403 => Err(CoreError::Internal(anyhow::anyhow!(
                    "Wallid authentication failed — check WALLID_API_KEY"
                ))),
                502..=504 => Err(CoreError::BadRequest(
                    "Payment provider is temporarily unavailable. Please try again in a moment or choose a different payment method.".into(),
                )),
                status_code => Err(CoreError::Internal(anyhow::anyhow!(
                    "Wallid returned {status_code}"
                ))),
            };
        }

        let wallid_resp: serde_json::Value = resp.json().await.map_err(|e| {
            CoreError::Internal(anyhow::anyhow!("Failed to parse Wallid response: {e}"))
        })?;

        let pid = wallid_resp["payment_id"]
            .as_str()
            .or_else(|| wallid_resp["id"].as_str())
            .map(str::to_string);
        let url = wallid_resp["checkout_url"]
            .as_str()
            .or_else(|| wallid_resp["authorisation_url"].as_str())
            .or_else(|| wallid_resp["redirect_url"].as_str())
            .unwrap_or("")
            .to_string();
        (pid, url)
    };

    // Store in database
    state
        .wallid_repo()
        .create(
            body.order_id,
            wallid_payment_id.as_deref(),
            amount_pence,
            Some(&checkout_url),
        )
        .await?;

    tracing::info!(
        order_id = %body.order_id,
        wallid_payment_id = ?wallid_payment_id,
        amount_pence,
        "Wallid payment created"
    );

    Ok(Json(ApiResponse::ok(CreatePaymentResponse {
        checkout_url,
        wallid_payment_id,
        amount: amount_pence,
        status: "pending".into(),
    })))
}

#[derive(Debug, Deserialize)]
pub struct WallidWebhookPayload {
    pub wallid_payment_id: Option<String>,
    pub payment_id: Option<String>,
    pub status: String,
    pub payer_name: Option<String>,
}

/// POST /api/v1/wallid/webhook
pub async fn webhook(
    State(state): State<AppState>,
    _headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, CoreError> {
    let payload: WallidWebhookPayload = serde_json::from_slice(&body)
        .map_err(|e| CoreError::BadRequest(format!("Invalid JSON: {e}")))?;

    // Extract payment ID from either field
    let payment_id = payload
        .wallid_payment_id
        .as_deref()
        .or(payload.payment_id.as_deref())
        .ok_or_else(|| CoreError::BadRequest("Missing payment_id in webhook".into()))?;

    tracing::info!(
        payment_id = %payment_id,
        status = %payload.status,
        "Wallid webhook received"
    );

    match payload.status.as_str() {
        "completed" | "paid" | "success" | "settled" => {
            let updated = state
                .wallid_repo()
                .mark_completed(payment_id, payload.payer_name.as_deref())
                .await?;

            if updated
                && let Some(payment) = state.wallid_repo().find_by_wallid_id(payment_id).await?
            {
                // Idempotency: only process if order is pending
                if order_is_pending(&state, payment.order_id).await? {
                    state
                        .order_repo()
                        .update_status(payment.order_id, "paid")
                        .await?;

                    tracing::info!(order_id = %payment.order_id, "Wallid payment completed — order marked paid");

                    // Send branded invoice (idempotent)
                    if let Err(e) =
                        crate::invoice::send_invoice_for_order(&state, payment.order_id).await
                    {
                        tracing::warn!(error = %e, "Failed to send invoice after Wallid payment");
                    }
                }
            }
        }
        "failed" | "cancelled" | "expired" => {
            let _ = state.wallid_repo().mark_failed(payment_id).await;
            tracing::warn!(payment_id = %payment_id, status = %payload.status, "Wallid payment failed");
        }
        _ => {
            tracing::debug!(status = %payload.status, "Unhandled Wallid webhook status — ignoring");
        }
    }

    Ok(StatusCode::OK)
}

/// GET /api/v1/wallid/status/{order_id}
pub async fn payment_status(
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let payment = state
        .wallid_repo()
        .find_by_order_id(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("No Wallid payment for this order".into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "status": payment.status,
        "checkout_url": payment.checkout_url,
        "confirmed_at": payment.confirmed_at,
    }))))
}

/// Check if an order is still pending payment.
async fn order_is_pending(state: &AppState, order_id: Uuid) -> Result<bool, CoreError> {
    if let Some(order) = state.order_repo().find_by_id(order_id).await? {
        Ok(order.status == "pending_payment")
    } else {
        Ok(false)
    }
}
