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
        // This preserves backward compatibility for the hosted-checkout pattern.
        let random_id = Uuid::new_v4().to_string().replace('-', "");
        let base = &config.fena_checkout_url;
        let url = format!("{base}/pay/{random_id}?amount={total}&reference={order_number}");
        let id = format!("fena_{}", Uuid::new_v4().to_string().replace('-', ""));
        (id, url)
    } else {
        // Real FENA API call
        let client = crate::http_client::build_http_client();
        let api_url = format!("{}/payments", config.fena_api_base);

        let resp = client
            .post(&api_url)
            .bearer_auth(&config.fena_api_key)
            .json(&serde_json::json!({
                "amount": format!("{total}"),
                "currency": "GBP",
                "reference": order_number,
                "redirect_url": format!("{}/payment/fena/complete", config.public_base_url),
                "webhook_url": format!("{}/api/v1/fena/webhook", config.public_base_url),
            }))
            .send()
            .await
            .map_err(|e| CoreError::Internal(anyhow::anyhow!("FENA API error: {e}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body_text = resp.text().await.unwrap_or_default();
            tracing::error!(status = %status, body = %body_text, "FENA API error");
            return Err(CoreError::Internal(anyhow::anyhow!(
                "FENA returned {status}"
            )));
        }

        let fena_resp: serde_json::Value = resp.json().await.map_err(|e| {
            CoreError::Internal(anyhow::anyhow!("Failed to parse FENA response: {e}"))
        })?;

        let pid = fena_resp["payment_id"]
            .as_str()
            .or_else(|| fena_resp["id"].as_str())
            .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Missing FENA payment ID")))?
            .to_string();
        let url = fena_resp["checkout_url"]
            .as_str()
            .or_else(|| fena_resp["redirect_url"].as_str())
            .unwrap_or("")
            .to_string();
        (pid, url)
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
                    base_url: state.config().public_base_url.clone(),
                };
                let mut ctx = std::collections::HashMap::new();
                ctx.insert("first_name".to_string(), serde_json::json!(data.first_name));
                ctx.insert(
                    "order_number".to_string(),
                    serde_json::json!(data.order_number),
                );
                ctx.insert("coin".to_string(), serde_json::json!(data.coin));
                ctx.insert("amount".to_string(), serde_json::json!(data.amount));
                ctx.insert("gbp_total".to_string(), serde_json::json!(data.gbp_total));
                ctx.insert("shipping".to_string(), serde_json::json!(data.shipping));
                ctx.insert(
                    "confirmations".to_string(),
                    serde_json::json!(data.confirmations),
                );
                ctx.insert("base_url".to_string(), serde_json::json!(data.base_url));

                match ecom_email::templates::render("payment_received", &ctx) {
                    Ok(html) => {
                        if let Err(e) = sender
                            .send(&email, &format!("Payment Received - {order_number}"), &html)
                            .await
                        {
                            tracing::warn!(error = %e, "Failed to enqueue payment received email");
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "Failed to render payment received template");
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
