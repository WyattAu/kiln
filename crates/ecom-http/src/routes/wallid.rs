//! Wallid Pay-by-Bank payment routes.
//!
//! API reference: `https://payment-api.wallid.co/api/payment-gw/v1`
//!
//! - `POST /api/v1/wallid/create-payment` — create a Wallid hosted payment session.
//! - `POST /api/v1/wallid/webhook` — Wallid webhook handler (HMAC-signed).
//! - `GET  /api/v1/wallid/status/{order_id}` — payment status.
//!
//! Authentication: HTTP Basic Auth with `KeyId:KeySecret`.
//! Amounts are in minor units (pence for GBP).

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use ecom_core::{ApiResponse, CoreError};
use hmac::{Hmac, Mac};
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

use crate::state::AppState;

type HmacSha256 = Hmac<Sha256>;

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
#[allow(clippy::too_many_lines)]
pub async fn create_payment(
    State(state): State<AppState>,
    Json(body): Json<CreatePaymentRequest>,
) -> Result<Json<ApiResponse<CreatePaymentResponse>>, CoreError> {
    // Feature-flag guard
    crate::payment_guard::require_provider(&state, "wallid")?;

    let config = state.config();

    // Look up the order + items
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

    let amount_minor: i64 = (order.total * rust_decimal::Decimal::from(100))
        .to_i64()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Failed to convert amount")))?;

    // Fetch order items for the Wallid `items[]` array (required by API).
    let items = state.order_repo().get_items(order.id).await?;

    let wallid_items: Vec<serde_json::Value> = items
        .iter()
        .map(|item| {
            serde_json::json!({
                "name": &item.product_name,
                "category": "Peptides",
                "price_minor": (item.price * rust_decimal::Decimal::from(item.quantity) * rust_decimal::Decimal::from(100))
                    .to_i64()
                    .unwrap_or(0),
                "image_url": format!("{}/logo-icon.svg", config.public_base_url),
                "product_url": format!("{}/products", config.public_base_url),
            })
        })
        .collect();

    let base_url = if config.wallid_api_base.is_empty() {
        "https://payment-api.wallid.co/api/payment-gw/v1".to_string()
    } else {
        config.wallid_api_base.clone()
    };

    let (wallid_payment_id, checkout_url) = if config.wallid_api_key.is_empty() {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "Pay by Bank (Wallid) is not configured. Please use Cryptocurrency or Direct Debit."
        )));
    } else {
        // Circuit breaker: fail fast if Wallid has been failing repeatedly.
        if let Some(cb) = state.circuit_breakers().for_provider("wallid")
            && !cb.allow()
        {
            tracing::warn!(
                state = cb.state_str(),
                "Wallid circuit breaker open — failing fast"
            );
            return Err(CoreError::BadRequest(
                "Pay by Bank is temporarily unavailable. Please use Cryptocurrency or Direct Debit.".into(),
            ));
        }

        // Real Wallid API call using HTTP Basic Auth (KeyId:KeySecret)
        let client = crate::http_client::build_http_client();
        let api_url = format!("{base_url}/create");

        // Basic Auth: username = WALLID_API_KEY (KeyId),
        //             password = WALLID_API_SECRET (KeySecret).
        let key_secret = if config.wallid_api_secret.is_empty() {
            &config.wallid_webhook_secret
        } else {
            &config.wallid_api_secret
        };

        let resp = client
            .post(&api_url)
            .basic_auth(&config.wallid_api_key, Some(key_secret))
            .json(&serde_json::json!({
                "order_id": order.order_number,
                "amount": amount_minor,
                "currency": "GBP",
                "success_url": format!("{}/payment/wallid/complete", config.public_base_url),
                "fail_url": format!("{}/payment/wallid/failed", config.public_base_url),
                "customer_email": order.email,
                "items": wallid_items,
            }))
            .send()
            .await
            .map_err(|e| {
                // Network error — record circuit breaker failure
                if let Some(cb) = state.circuit_breakers().for_provider("wallid") {
                    cb.record_failure();
                }
                CoreError::Internal(anyhow::anyhow!("Wallid API error: {e}"))
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body_text = resp.text().await.unwrap_or_default();
            tracing::error!(status = %status, body = %body_text, "Wallid API error");

            // Record failure for 5xx errors (server-side problems)
            if status.is_server_error()
                && let Some(cb) = state.circuit_breakers().for_provider("wallid")
            {
                cb.record_failure();
            }

            return match status.as_u16() {
                401 | 403 => {
                    tracing::error!("Wallid API rejected credentials — account may not be activated yet");
                    Err(CoreError::BadRequest(
                        "Pay by Bank is being set up. Please use Cryptocurrency or Direct Debit for now.".into(),
                    ))
                }
                502..=504 => Err(CoreError::BadRequest(
                    "Payment provider is temporarily unavailable. Please try again in a moment or choose a different payment method.".into(),
                )),
                status_code => Err(CoreError::Internal(anyhow::anyhow!(
                    "Wallid returned {status_code}: {body_text}"
                ))),
            };
        }

        // Success — record it for the circuit breaker
        if let Some(cb) = state.circuit_breakers().for_provider("wallid") {
            cb.record_success();
        }

        let wallid_resp: serde_json::Value = resp.json().await.map_err(|e| {
            CoreError::Internal(anyhow::anyhow!("Failed to parse Wallid response: {e}"))
        })?;

        let pid = wallid_resp["api_payment_id"].as_str().map(str::to_string);
        let url = wallid_resp["payment_link"]
            .as_str()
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
            amount_minor,
            Some(&checkout_url),
        )
        .await?;

    tracing::info!(
        order_id = %body.order_id,
        wallid_payment_id = ?wallid_payment_id,
        amount_minor,
        "Wallid payment session created"
    );

    Ok(Json(ApiResponse::ok(CreatePaymentResponse {
        checkout_url,
        wallid_payment_id,
        amount: amount_minor,
        status: "pending".into(),
    })))
}

// ── Webhook ─────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct WallidWebhookEvent {
    event_id: String,
    api_payment_id: String,
    order_id: String,
    status: String,
    #[serde(default)]
    status_error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WallidWebhookPayload {
    events: Vec<WallidWebhookEvent>,
}

/// POST /api/v1/wallid/webhook
///
/// Wallid sends HMAC-signed webhook events. The payload is a JSON array
/// wrapper: `{"events": [...]}`. Each event has a `status` of
/// `SUCCESS`, `FAILED`, or `EXPIRED`.
pub async fn webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, CoreError> {
    // Verify HMAC signature if webhook secret is configured
    let config = state.config();
    if !config.wallid_webhook_secret.is_empty()
        && let Err(e) = verify_wallid_signature(&headers, &body, &config.wallid_webhook_secret)
    {
        tracing::warn!(error = %e, "Wallid webhook signature verification failed");
        return Err(CoreError::BadRequest("Invalid signature".into()));
    }

    let payload: WallidWebhookPayload = serde_json::from_slice(&body)
        .map_err(|e| CoreError::BadRequest(format!("Invalid JSON: {e}")))?;

    for event in &payload.events {
        tracing::info!(
            event_id = %event.event_id,
            payment_id = %event.api_payment_id,
            order_id = %event.order_id,
            status = %event.status,
            "Wallid webhook event received"
        );

        match event.status.as_str() {
            "SUCCESS" => {
                let updated = state
                    .wallid_repo()
                    .mark_completed(&event.api_payment_id, None)
                    .await?;

                if updated
                    && let Some(payment) = state
                        .wallid_repo()
                        .find_by_wallid_id(&event.api_payment_id)
                        .await?
                {
                    // Idempotency: only process if order is pending
                    if order_is_pending(&state, payment.order_id).await? {
                        // Use unified payment confirmation pipeline.
                        if let Err(e) = crate::services::payment_pipeline::confirm_payment(
                            &state,
                            payment.order_id,
                            "Wallid",
                        )
                        .await
                        {
                            tracing::error!(error = %e, order_id = %payment.order_id, "Wallid confirm_payment failed");
                        }
                    }
                }
            }
            "FAILED" | "EXPIRED" => {
                let _ = state.wallid_repo().mark_failed(&event.api_payment_id).await;
                // Release stock reservation on failure.
                if let Some(payment) = state
                    .wallid_repo()
                    .find_by_wallid_id(&event.api_payment_id)
                    .await?
                    && let Err(e) = state
                        .stock_service()
                        .release_reservation(payment.order_id)
                        .await
                {
                    tracing::warn!(error = %e, order_id = %payment.order_id, "Failed to release stock on Wallid payment {}", event.status);
                }
                tracing::warn!(
                    payment_id = %event.api_payment_id,
                    status = %event.status,
                    error = ?event.status_error,
                    "Wallid payment failed/expired — stock released"
                );
            }
            other => {
                tracing::debug!(status = other, "Non-final Wallid webhook status — ignoring");
            }
        }
    }

    Ok(StatusCode::OK)
}

/// Verify the Wallid webhook HMAC-SHA256 signature.
///
/// Signature format: `sha256=<lowercase hex of HMAC-SHA256(secret, "{timestamp}.{body}")>`
fn verify_wallid_signature(headers: &HeaderMap, body: &[u8], secret: &str) -> Result<(), String> {
    let ts = headers
        .get("X-Webhook-Timestamp")
        .and_then(|v| v.to_str().ok())
        .ok_or("Missing X-Webhook-Timestamp header")?;

    let provided_sig = headers
        .get("X-Webhook-Signature")
        .and_then(|v| v.to_str().ok())
        .ok_or("Missing X-Webhook-Signature header")?;

    // Replay protection: reject timestamps older than 5 minutes
    let ts_int: i64 = ts
        .parse()
        .map_err(|_| "Invalid timestamp format".to_string())?;
    let now = chrono::Utc::now().timestamp();
    if (now - ts_int).abs() > 300 {
        return Err("Webhook timestamp too old (replay protection)".into());
    }

    // Build the signed message: "{timestamp}.{raw_body}"
    let mut msg = Vec::with_capacity(ts.len() + 1 + body.len());
    msg.extend_from_slice(ts.as_bytes());
    msg.push(b'.');
    msg.extend_from_slice(body);

    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| "HMAC key error".to_string())?;
    mac.update(&msg);
    let expected = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));

    // Constant-time comparison
    if constant_time_eq::constant_time_eq(expected.as_bytes(), provided_sig.as_bytes()) {
        Ok(())
    } else {
        Err("Signature mismatch".into())
    }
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
