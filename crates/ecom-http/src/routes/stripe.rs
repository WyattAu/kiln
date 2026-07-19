//! Stripe payment routes.
//!
//! - `POST /api/v1/payments/stripe/create-intent` — create a PaymentIntent.
//! - `POST /api/v1/payments/stripe/webhook` — Stripe webhook handler.
//! - `GET  /api/v1/payments/stripe/status/{order_id}` — payment status.

#![allow(clippy::doc_markdown)]

use std::fmt::Write;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::stripe_repo::CreateStripePayment;
use hmac::{Hmac, Mac};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

use crate::state::AppState;

type HmacSha256 = Hmac<Sha256>;

const STRIPE_API_BASE: &str = "https://api.stripe.com/v1/payment_intents";

// ── Create PaymentIntent ───────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreateIntentRequest {
    pub token: Uuid,
}

#[derive(Debug, Serialize)]
pub struct CreateIntentResponse {
    pub client_secret: String,
    pub payment_intent_id: String,
    pub amount: i64,
    pub currency: String,
}

/// POST /api/v1/payments/stripe/create-intent
pub async fn create_intent(
    State(state): State<AppState>,
    Json(body): Json<CreateIntentRequest>,
) -> Result<Json<ApiResponse<CreateIntentResponse>>, CoreError> {
    // Feature-flag guard — 404 if Stripe is disabled
    crate::payment_guard::require_provider(&state, "stripe")?;

    let secret_key = require_stripe_key(&state)?;

    // Look up the order
    let repo = state.order_repo();
    let order = repo
        .find_by_token(body.token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if order.status != "pending_payment" {
        return Err(CoreError::BadRequest(
            "Order is not awaiting payment".into(),
        ));
    }

    // Check for existing Stripe payment
    if let Some(existing) = state.stripe_repo().find_by_order_id(order.id).await? {
        if existing.status == "succeeded" {
            return Err(CoreError::BadRequest("Order already paid".into()));
        }
        // Return existing client_secret for retry
        return Ok(Json(ApiResponse::ok(CreateIntentResponse {
            client_secret: existing.client_secret,
            payment_intent_id: existing.payment_intent_id,
            amount: existing.amount,
            currency: existing.currency,
        })));
    }

    // Convert total to pence (Stripe's smallest unit)
    let amount_pence: i64 = (order.total * Decimal::from(100))
        .to_i64()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Failed to convert amount")))?;

    // Create PaymentIntent via Stripe API
    let client = crate::http_client::build_http_client();
    let params = [
        ("amount".to_string(), amount_pence.to_string()),
        ("currency".to_string(), "gbp".to_string()),
        ("metadata[order_id]".to_string(), order.id.to_string()),
        (
            "metadata[order_number]".to_string(),
            order.order_number.clone(),
        ),
        (
            "automatic_payment_methods[enabled]".to_string(),
            "true".to_string(),
        ),
    ];

    let resp = client
        .post(STRIPE_API_BASE)
        .bearer_auth(&secret_key)
        .form(&params)
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Stripe API error: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        tracing::error!(status = %status, body = %body_text, "Stripe API error");
        return Err(CoreError::Internal(anyhow::anyhow!(
            "Stripe API returned {status}"
        )));
    }

    let pi: serde_json::Value = resp.json().await.map_err(|e| {
        CoreError::Internal(anyhow::anyhow!("Failed to parse Stripe response: {e}"))
    })?;

    let payment_intent_id = pi["id"]
        .as_str()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Missing payment_intent id")))?
        .to_string();
    let client_secret = pi["client_secret"]
        .as_str()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Missing client_secret")))?
        .to_string();

    // Store in database
    state
        .stripe_repo()
        .create(CreateStripePayment {
            order_id: order.id,
            payment_intent_id: payment_intent_id.clone(),
            client_secret: client_secret.clone(),
            amount: amount_pence,
            currency: "gbp".to_string(),
        })
        .await?;

    tracing::info!(
        order_id = %order.id,
        payment_intent_id = %payment_intent_id,
        "Stripe PaymentIntent created"
    );

    Ok(Json(ApiResponse::ok(CreateIntentResponse {
        client_secret,
        payment_intent_id,
        amount: amount_pence,
        currency: "gbp".to_string(),
    })))
}

// ── Webhook ────────────────────────────────────────────────────────

/// POST /api/v1/payments/stripe/webhook
#[allow(clippy::too_many_lines)]
pub async fn webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, CoreError> {
    let webhook_secret = state.config().stripe_webhook_secret.clone();
    if webhook_secret.is_empty() {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "Stripe webhook secret not configured"
        )));
    }

    // Verify webhook signature
    let sig = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| CoreError::BadRequest("Missing Stripe signature".into()))?;

    let payload_str = std::str::from_utf8(&body)
        .map_err(|_| CoreError::BadRequest("Invalid UTF-8 in webhook body".into()))?;

    // Parse the event
    let event: serde_json::Value = if webhook_secret.is_empty() {
        serde_json::from_slice(&body)
            .map_err(|e| CoreError::BadRequest(format!("Invalid JSON: {e}")))?
    } else {
        // Verify signature using HMAC-SHA256
        verify_stripe_signature(&webhook_secret, payload_str, sig)?;
        serde_json::from_str(payload_str)
            .map_err(|e| CoreError::BadRequest(format!("Invalid JSON: {e}")))?
    };

    let event_type = event["type"].as_str().unwrap_or("unknown");
    tracing::info!(event_type = %event_type, "Stripe webhook received");

    match event_type {
        "payment_intent.succeeded" => {
            let pi = &event["data"]["object"];
            let payment_intent_id = pi["id"].as_str().unwrap_or("");
            if payment_intent_id.is_empty() {
                return Ok(StatusCode::OK);
            }

            // Update payment record
            let card_brand =
                pi["charges"]["data"][0]["payment_method_details"]["card"]["brand"].as_str();
            let card_last4 =
                pi["charges"]["data"][0]["payment_method_details"]["card"]["last4"].as_str();
            let receipt_url = pi["charges"]["data"][0]["receipt_url"].as_str();
            let payment_method_id = pi["payment_method"].as_str();

            let _ = state
                .stripe_repo()
                .mark_confirmed(
                    payment_intent_id,
                    payment_method_id,
                    card_brand,
                    card_last4,
                    receipt_url,
                )
                .await
                .map_err(|e| {
                    tracing::error!(error = ?e, payment_intent_id, "Failed to mark Stripe payment confirmed in DB");
                    e
                })?;

            // Look up order and mark as paid via unified pipeline
            if let Some(payment) = state
                .stripe_repo()
                .find_by_intent_id(payment_intent_id)
                .await?
            {
                if let Err(e) = crate::services::payment_pipeline::confirm_payment(
                    &state,
                    payment.order_id,
                    "Stripe",
                )
                .await
                {
                    tracing::error!(error = %e, order_id = %payment.order_id, "Stripe confirm_payment failed");
                }
            }
        }
        "payment_intent.payment_failed" => {
            let pi_id = event["data"]["object"]["id"].as_str().unwrap_or("");
            tracing::warn!(payment_intent_id = %pi_id, "Stripe payment failed");

            if let Some(payment) = state
                .stripe_repo()
                .find_by_intent_id(pi_id)
                .await
                .ok()
                .flatten()
                && let Err(e) = state
                    .stock_service()
                    .release_reservation(payment.order_id)
                    .await
            {
                tracing::warn!(error = %e, order_id = %payment.order_id, "Failed to release stock on Stripe payment failure");
            }
        }
        "payment_intent.canceled" => {
            let pi_id = event["data"]["object"]["id"].as_str().unwrap_or("");
            tracing::info!(payment_intent_id = %pi_id, "Stripe payment canceled");

            if let Some(payment) = state
                .stripe_repo()
                .find_by_intent_id(pi_id)
                .await
                .ok()
                .flatten()
                && let Err(e) = state
                    .stock_service()
                    .release_reservation(payment.order_id)
                    .await
            {
                tracing::warn!(error = %e, order_id = %payment.order_id, "Failed to release stock on Stripe payment cancellation");
            }
        }
        "charge.refunded" => {
            let order_id_str = event["data"]["object"]["metadata"]["order_id"]
                .as_str()
                .unwrap_or("");
            if let Ok(order_id) = uuid::Uuid::parse_str(order_id_str) {
                if let Err(e) = state.stock_service().restore_stock(order_id).await {
                    tracing::warn!(error = %e, order_id = %order_id, "Failed to restore stock on Stripe refund");
                }
                let _ = state.order_repo().update_status(order_id, "refunded").await;
            }
            tracing::info!("Stripe charge refunded event processed");
        }
        _ => {
            tracing::debug!(event_type = %event_type, "Unhandled Stripe event type");
        }
    }

    Ok(StatusCode::OK)
}

// ── Status ─────────────────────────────────────────────────────────

/// GET /api/v1/payments/stripe/status/{order_id}
pub async fn payment_status(
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let payment = state
        .stripe_repo()
        .find_by_order_id(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("No Stripe payment for this order".into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "status": payment.status,
        "card_brand": payment.card_brand,
        "card_last4": payment.card_last4,
        "confirmed_at": payment.confirmed_at,
    }))))
}

// ── Helpers ────────────────────────────────────────────────────────

fn require_stripe_key(state: &AppState) -> Result<String, CoreError> {
    let key = state.config().stripe_secret_key.clone();
    if key.is_empty() {
        return Err(CoreError::BadRequest(
            "Stripe payments are not configured. Set STRIPE_SECRET_KEY.".into(),
        ));
    }
    Ok(key)
}

/// Verify a Stripe webhook signature using HMAC-SHA256.
fn verify_stripe_signature(secret: &str, payload: &str, sig_header: &str) -> Result<(), CoreError> {
    let parts: std::collections::HashMap<&str, &str> = sig_header
        .split(',')
        .filter_map(|p| {
            let mut iter = p.split('=');
            let key = iter.next()?.trim();
            let value = iter.next()?.trim();
            Some((key, value))
        })
        .collect();

    let timestamp = parts
        .get("t")
        .copied()
        .ok_or_else(|| CoreError::BadRequest("Missing timestamp in Stripe signature".into()))?;
    let v1_signature = parts
        .get("v1")
        .copied()
        .ok_or_else(|| CoreError::BadRequest("Missing v1 signature in Stripe header".into()))?;

    let signed_payload = format!("{timestamp}.{payload}");

    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid HMAC key length")))?;
    mac.update(signed_payload.as_bytes());

    let expected_hex: String =
        mac.finalize()
            .into_bytes()
            .iter()
            .fold(String::new(), |mut acc, b| {
                let _ = write!(acc, "{b:02x}");
                acc
            });

    // Constant-time comparison
    if expected_hex.len() == v1_signature.len()
        && expected_hex
            .as_bytes()
            .iter()
            .zip(v1_signature.as_bytes().iter())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
    {
        Ok(())
    } else {
        Err(CoreError::BadRequest("Invalid Stripe signature".into()))
    }
}
