use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::fena_repo::FenaStatusRow;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct CreateFenaPaymentRequest {
    pub order_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct WebhookPayload {
    pub fena_payment_id: String,
    pub status: String,
    pub paid_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Serialize)]
pub struct FenaPaymentResponse {
    pub fena_payment_id: String,
    pub checkout_url: String,
    pub amount: Decimal,
    pub status: String,
}

pub type FenaStatusResponse = FenaStatusRow;

/// `POST /api/v1/fena/payment/verify/{order_id}`
///
/// Called by the frontend when the customer returns from the Fena checkout
/// page. This calls the Fena public status-check API to verify the payment
/// was actually completed, then marks the order as paid and triggers all
/// post-payment flows (email, invoice, etc).
///
/// This is the PRIMARY payment confirmation mechanism. The webhook handler
/// exists as a backup but may not fire if Fena doesn't support server-to-
/// server webhooks.
pub async fn verify_payment(
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.fena_repo();
    let config = state.config();

    // Look up the Fena payment for this order via direct SQL
    let row: Option<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id, fena_payment_id, status FROM fena_payments WHERE order_id = $1",
    )
    .bind(order_id)
    .fetch_optional(state.pool())
    .await
    .map_err(|e| CoreError::Internal(anyhow::anyhow!("DB error: {e}")))?;

    let (payment_id, fena_payment_id, db_status) =
        row.ok_or_else(|| CoreError::NotFound("No Fena payment found for this order".into()))?;

    // Call the Fena public status check API
    let client = crate::http_client::build_http_client();
    let check_url = format!(
        "{}/public/payment-flow/payment/{}",
        config.fena_api_base, fena_payment_id
    );

    let resp = client
        .get(&check_url)
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Fena status check failed: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        tracing::warn!(status = %status, body = %body, "Fena status check returned non-200");
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "verified": false,
            "status": "unknown",
            "message": "Could not verify payment status. Please contact support if you have paid."
        }))));
    }

    let fena_resp: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Failed to parse Fena status: {e}")))?;

    tracing::info!(order_id = %order_id, fena_response = %fena_resp, "Fena status check");

    // Check the payment status from Fena's response
    let fena_status = fena_resp["status"]
        .as_str()
        .or_else(|| fena_resp["paymentStatus"].as_str())
        .unwrap_or("unknown");

    let is_paid = fena_status.eq_ignore_ascii_case("paid")
        || fena_status.eq_ignore_ascii_case("completed")
        || fena_status.eq_ignore_ascii_case("success")
        || fena_status.eq_ignore_ascii_case("settled");

    if is_paid && db_status != "paid" {
        // Mark payment as paid in DB
        repo.update_payment_status(payment_id, "paid", Some(chrono::Utc::now()))
            .await?;
        repo.mark_order_paid(order_id).await?;

        tracing::info!(order_id = %order_id, "Fena payment verified — order marked as paid");

        // Send payment received email
        if let Some(sender) = state.email_sender() {
            let order_details = repo.get_order_email_details(order_id).await;
            if let Ok(Some((order_number, email, first_name, total, shipping_cost))) =
                order_details
            {
                let data = ecom_email::templates::PaymentReceivedData {
                    first_name,
                    order_number: order_number.clone(),
                    coin: "Fena".to_string(),
                    amount: format!("{total}"),
                    gbp_total: format!("{total}"),
                    shipping: format!("{shipping_cost}"),
                    confirmations: 1,
                };

                if let Some(Ok(html)) = state.render_email(
                    ecom_email::templates::template_names::PAYMENT_RECEIVED,
                    &data,
                ) && let Err(e) = sender
                    .send(&email, &format!("Payment Received - {order_number}"), &html)
                    .await
                {
                    tracing::warn!(error = %e, "Failed to enqueue payment received email");
                }
            }
        }

        // Send branded invoice
        if let Err(e) = crate::invoice::send_invoice_for_order(&state, order_id).await {
            tracing::warn!(error = %e, "Failed to send invoice after Fena payment verification");
        }
    } else if is_paid {
        tracing::debug!(order_id = %order_id, "Fena payment already processed — idempotent skip");
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "verified": is_paid,
        "status": fena_status,
        "fena_payment_id": fena_payment_id,
    }))))
}

#[allow(clippy::too_many_lines)]
pub async fn create_payment(
    State(state): State<AppState>,
    Json(body): Json<CreateFenaPaymentRequest>,
) -> Result<Json<ApiResponse<FenaPaymentResponse>>, CoreError> {
    // Feature-flag guard — 404 if FENA is disabled
    crate::payment_guard::require_provider(&state, "fena")?;

    let repo = state.fena_repo();
    let config = state.config();

    let (order_id, order_number, total) = repo
        .find_pending_payment_order(body.order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found or already paid".into()))?;

    let (fena_payment_id, checkout_url) = if config.fena_api_key.is_empty() {
        // Fallback: synthesise checkout URL when no API key is configured.
        let random_id = Uuid::new_v4().to_string().replace('-', "");
        let base = &config.fena_checkout_url;
        let url = format!("{base}/pay/{random_id}?amount={total}&reference={order_number}");
        let id = format!("fena_{}", Uuid::new_v4().to_string().replace('-', ""));
        (id, url)
    } else {
        // Circuit breaker: fail fast if Fena has been failing repeatedly.
        if let Some(cb) = state.circuit_breakers().for_provider("fena")
            && !cb.allow()
        {
            tracing::warn!(state = cb.state_str(), "Fena circuit breaker open — failing fast");
            return Err(CoreError::BadRequest(
                "Pay by Bank is temporarily unavailable. Please use Cryptocurrency or Direct Debit.".into(),
            ));
        }

        // Real Fena API call.
        // API: POST https://epos.api.prod-gcp.fena.co/open/payments/single/create-and-process
        // Auth: integration-id + secret-key headers
        let client = crate::http_client::build_http_client();
        let api_url = format!("{}/open/payments/single/create-and-process", config.fena_api_base);

        // Fena requires reference <= 12 chars. Truncate order number.
        let short_ref = if order_number.len() > 12 {
            &order_number[order_number.len().saturating_sub(12)..]
        } else {
            &order_number
        };

        let resp = client
            .post(&api_url)
            .header("integration-id", &config.fena_api_key)
            .header("secret-key", &config.fena_api_secret)
            .json(&serde_json::json!({
                "reference": short_ref,
                "amount": format!("{total}"),
                "bankAccount": "",
                "customerEmail": "",
                "customerName": "",
                "items": [],
                "customRedirectUrl": format!("{}/payment/fena/complete?order_id={}", config.public_base_url, order_id),
            }))
            .send()
            .await
            .map_err(|e| {
                if let Some(cb) = state.circuit_breakers().for_provider("fena") {
                    cb.record_failure();
                }
                tracing::error!(error = %e, "Fena API network error");
                CoreError::Internal(anyhow::anyhow!("FENA API error: {e}"))
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body_text = resp.text().await.unwrap_or_default();
            tracing::error!(status = %status, body = %body_text, "FENA API error");

            if status.is_server_error()
                && let Some(cb) = state.circuit_breakers().for_provider("fena")
            {
                cb.record_failure();
            }

            return match status.as_u16() {
                401 | 403 => Err(CoreError::BadRequest(
                    "Pay by Bank is being set up. Please use Cryptocurrency or Direct Debit for now.".into(),
                )),
                502..=504 => Err(CoreError::BadRequest(
                    "Payment provider is temporarily unavailable. Please try again or choose a different payment method.".into(),
                )),
                status_code => Err(CoreError::Internal(anyhow::anyhow!(
                    "FENA returned {status_code}: {body_text}"
                ))),
            };
        }

        // Success — record it for the circuit breaker
        if let Some(cb) = state.circuit_breakers().for_provider("fena") {
            cb.record_success();
        }

        let fena_resp: serde_json::Value = resp.json().await.map_err(|e| {
            CoreError::Internal(anyhow::anyhow!("Failed to parse FENA response: {e}"))
        })?;

        // Fena response: { "created": true, "result": { "link": "https://pay.fena.co/..." } }
        let created = fena_resp["created"].as_bool().unwrap_or(false);
        if !created {
            return Err(CoreError::Internal(anyhow::anyhow!(
                "FENA payment not created: {fena_resp}"
            )));
        }

        let url = fena_resp["result"]["link"]
            .as_str()
            .unwrap_or("")
            .to_string();

        // Extract hashed ID from the link URL (after the last '=')
        let hashed_id = url
            .rsplit('=')
            .next()
            .unwrap_or("")
            .to_string();

        (hashed_id, url)
    };

    let _id: Uuid = repo
        .create_payment(order_id, &fena_payment_id, total, &checkout_url)
        .await?;

    tracing::info!(
        fena_payment_id = %fena_payment_id,
        order_id = %order_id,
        amount = %total,
        "FENA payment created"
    );

    Ok(Json(ApiResponse::ok(FenaPaymentResponse {
        fena_payment_id,
        checkout_url,
        amount: total,
        status: "pending".into(),
    })))
}

pub async fn get_status(
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<FenaStatusResponse>>, CoreError> {
    let repo = state.fena_repo();

    let row = repo
        .get_status_by_order(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("No Fena payment found for this order".into()))?;

    Ok(Json(ApiResponse::ok(row)))
}

pub async fn webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    type HmacSha256 = Hmac<Sha256>;

    let webhook_secret = &state.config().fena_webhook_secret;
    if webhook_secret.is_empty() {
        return Err(CoreError::BadRequest(
            "Fena webhook secret not configured".into(),
        ));
    }

    let signature_header = headers
        .get("X-Fena-Signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let mut mac = HmacSha256::new_from_slice(webhook_secret.as_bytes())
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid webhook secret length")))?;
    mac.update(&body_bytes);
    let computed = hex::encode(mac.finalize().into_bytes());

    if !constant_time_eq::constant_time_eq(computed.as_bytes(), signature_header.as_bytes()) {
        tracing::warn!("Fena webhook signature mismatch");
        return Err(CoreError::Unauthorized);
    }

    let body: WebhookPayload = serde_json::from_slice(&body_bytes)
        .map_err(|_| CoreError::BadRequest("Invalid webhook payload".into()))?;

    Box::pin(process_webhook(state, body)).await
}

async fn process_webhook(
    state: AppState,
    body: WebhookPayload,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.fena_repo();

    let (payment_id, order_id, current_status) = repo
        .find_by_fena_payment_id(&body.fena_payment_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Fena payment not found".into()))?;

    repo.update_payment_status(payment_id, &body.status, body.paid_at)
        .await?;

    if body.status == "paid" {
        // Idempotency: skip if order is already paid (webhook replay)
        if current_status == "paid" {
            tracing::debug!(order_id = %order_id, "FENA webhook replay — order already paid");
            return Ok(Json(ApiResponse::ok(
                serde_json::json!({"ok": true, "replay": true}),
            )));
        }

        repo.mark_order_paid(order_id).await?;

        tracing::info!(
            order_id = %order_id,
            fena_payment_id = %body.fena_payment_id,
            "FENA webhook: order marked as paid"
        );

        // Enqueue payment received email
        if let Some(sender) = state.email_sender() {
            let order_details = repo.get_order_email_details(order_id).await;

            if let Ok(Some((order_number, email, first_name, total, shipping_cost))) = order_details
            {
                let data = ecom_email::templates::PaymentReceivedData {
                    first_name,
                    order_number: order_number.clone(),
                    coin: "Fena".to_string(),
                    amount: format!("{total}"),
                    gbp_total: format!("{total}"),
                    shipping: format!("{shipping_cost}"),
                    confirmations: 1,
                };

                let html_result = state.render_email(
                    ecom_email::templates::template_names::PAYMENT_RECEIVED,
                    &data,
                );

                match html_result {
                    Some(Ok(html)) => {
                        if let Err(e) = sender
                            .send(&email, &format!("Payment Received - {order_number}"), &html)
                            .await
                        {
                            tracing::warn!(error = %e, "Failed to enqueue payment received email");
                        }
                    }
                    Some(Err(e)) => {
                        tracing::warn!(error = %e, "Failed to render payment received template");
                    }
                    None => {
                        tracing::warn!(
                            "Email globals not configured — skipping FENA payment received email"
                        );
                    }
                }
            }
        }

        // Deliver branded invoice (idempotent — guarded by invoice_sent_at)
        if let Err(e) = crate::invoice::send_invoice_for_order(&state, order_id).await {
            tracing::warn!(error = %e, "Failed to send invoice after FENA payment");
        }
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "ok": true,
    }))))
}
