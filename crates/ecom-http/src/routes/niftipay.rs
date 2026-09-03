//! `NiftiPay` card-to-crypto payment endpoints.
//!
//! `POST /api/v1/niftipay/payment/create` — validates a pending order and
//! creates an on-ramp pay-link at `NiftiPay`. The customer pays by card (or
//! bank transfer) at the hosted checkout; the provider converts to crypto,
//! delivers it to the invoice's deposit address, and the crypto invoice is
//! marked `paid` on-chain.
//!
//! `POST /api/v1/niftipay/payment/verify/{order_id}` — called by the
//! frontend when the customer returns from the hosted checkout. Polls the
//! `NiftiPay` order status server-side and confirms the order when paid
//! (webhooks are the primary path; this is the belt-and-braces fallback).
//!
//! `POST /api/v1/niftipay/webhook` — `NiftiPay` merchant webhook. Signed via
//! `x-signature: v1=<hex HMAC-SHA256(secret, "{ts}.{raw_body}")>` with a
//! ±5-minute replay window. Confirmations are idempotent through the
//! unified payment pipeline.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::AppState;

/// Request body for payment creation — the order's secure token.
#[derive(Debug, Deserialize)]
pub struct NiftiPayCreateRequest {
    pub token: Uuid,
}

/// Response with the `NiftiPay` hosted-checkout details.
#[derive(Debug, Serialize)]
pub struct NiftiPayCreateResponse {
    pub checkout_url: String,
    pub reference: String,
    pub amount: String,
    pub currency: String,
    pub order_number: String,
    pub network: String,
    pub asset: String,
    pub expires_at: String,
}

/// Whether a `NiftiPay` order status string means money has arrived.
#[must_use]
pub fn niftipay_status_is_paid(status: &str) -> bool {
    matches!(
        status.to_ascii_lowercase().as_str(),
        "paid" | "complete" | "completed"
    )
}

/// Whether a `NiftiPay` order status is a definitive terminal failure.
#[must_use]
pub fn niftipay_status_is_terminal_failure(status: &str) -> bool {
    matches!(
        status.to_ascii_lowercase().as_str(),
        "cancelled" | "canceled" | "expired" | "declined" | "refunded"
    )
}

/// `POST /api/v1/niftipay/payment/create`
///
/// Creates an on-ramp pay-link for the order. The customer pays by card at
/// the hosted checkout; the provider converts to crypto and settles into
/// the crypto invoice whose `paid` webhook confirms the order.
#[allow(clippy::too_many_lines)]
pub async fn create_payment(
    State(state): State<AppState>,
    Json(body): Json<NiftiPayCreateRequest>,
) -> Result<Json<ApiResponse<NiftiPayCreateResponse>>, CoreError> {
    crate::payment_guard::require_provider(&state, "niftipay")?;

    let config = state.config();
    if config.niftipay_api_key.is_empty() {
        return Err(CoreError::NotFound("Payment method not available".into()));
    }

    let order = state
        .order_repo()
        .find_by_token(body.token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if order.status != "pending_payment" {
        return Err(CoreError::Conflict(format!(
            "Order is not awaiting payment (status: {})",
            order.status
        )));
    }

    if order.payment_method != "niftipay" {
        return Err(CoreError::Conflict(format!(
            "Order payment method is {} (expected niftipay)",
            order.payment_method
        )));
    }

    // Reuse an existing pending checkout instead of stacking duplicate
    // NiftiPay orders for one of ours.
    if let Some(existing) = state.niftipay_repo().latest_by_order(order.id).await?
        && existing.status == "pending"
    {
        return Ok(Json(ApiResponse::ok(NiftiPayCreateResponse {
            checkout_url: existing.checkout_url,
            reference: existing.reference,
            amount: existing.fiat_amount.to_string(),
            currency: existing.fiat_currency,
            order_number: order.order_number,
            network: existing.network,
            asset: existing.asset,
            expires_at: (existing.created_at + chrono::Duration::hours(12)).to_rfc3339(),
        })));
    }

    let reference = order.order_number.clone();
    let amount = order.display_total;
    let currency = order.display_currency.clone();
    let network = config.niftipay_default_network.clone();
    let asset = config.niftipay_default_asset.clone();

    // Circuit breaker: fail fast if NiftiPay has been failing repeatedly.
    if let Some(cb) = state.circuit_breakers().for_provider("niftipay")
        && !cb.allow()
    {
        tracing::warn!(
            state = cb.state_str(),
            "NiftiPay circuit breaker open — failing fast"
        );
        return Err(CoreError::BadRequest(
            "Card payments are temporarily unavailable. Please try again or choose another \
             payment method."
                .into(),
        ));
    }

    let client = crate::http_client::build_http_client();
    let api_url = format!("{}/api/ramping/links", config.niftipay_api_base);

    let resp = client
        .post(&api_url)
        .header("x-api-key", &config.niftipay_api_key)
        .header("Accept", "application/json")
        .json(&serde_json::json!({
            "firstName": order.first_name,
            "lastName": order.last_name,
            "email": order.email,
            "fiatAmount": amount,
            "fiatCurrency": currency,
            "network": network,
            "asset": asset,
            "reference": reference,
        }))
        .send()
        .await
        .map_err(|e| {
            if let Some(cb) = state.circuit_breakers().for_provider("niftipay") {
                cb.record_failure();
            }
            tracing::error!(error = %e, "NiftiPay API network error");
            CoreError::Internal(anyhow::anyhow!("NiftiPay API error: {e}"))
        })?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        tracing::error!(status = %status, body = %body_text, "NiftiPay API error");

        if status.is_server_error()
            && let Some(cb) = state.circuit_breakers().for_provider("niftipay")
        {
            cb.record_failure();
        }

        return match status.as_u16() {
            401 | 403 => Err(CoreError::BadRequest(
                "Card payments are being set up. Please use Cryptocurrency or another payment \
                 method for now."
                    .into(),
            )),
            409 => Err(CoreError::Conflict(
                "A checkout already exists for this order. Please refresh and try again.".into(),
            )),
            429 => Err(CoreError::BadRequest(
                "Card payments are busy right now. Please retry in a moment.".into(),
            )),
            502..=504 => Err(CoreError::BadRequest(
                "Payment provider is temporarily unavailable. Please try again or choose a \
                 different payment method."
                    .into(),
            )),
            status_code => Err(CoreError::Internal(anyhow::anyhow!(
                "NiftiPay returned {status_code}: {body_text}"
            ))),
        };
    }

    if let Some(cb) = state.circuit_breakers().for_provider("niftipay") {
        cb.record_success();
    }

    let nifti_resp: serde_json::Value = resp.json().await.map_err(|e| {
        CoreError::Internal(anyhow::anyhow!("Failed to parse NiftiPay response: {e}"))
    })?;

    // Response: { url, token, order: { id, reference, ... }, link: {...} }
    let checkout_url = nifti_resp["url"].as_str().unwrap_or("").to_string();
    let niftipay_order_id = nifti_resp["order"]["id"]
        .as_str()
        .or_else(|| nifti_resp["order"]["orderId"].as_str())
        .unwrap_or("")
        .to_string();

    if checkout_url.is_empty() || niftipay_order_id.is_empty() {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "NiftiPay pay-link incomplete: {nifti_resp}"
        )));
    }

    state
        .niftipay_repo()
        .create_payment(
            order.id,
            &niftipay_order_id,
            &reference,
            amount,
            &currency,
            &network,
            &asset,
            &checkout_url,
        )
        .await?;

    tracing::info!(
        niftipay_order_id = %niftipay_order_id,
        order_id = %order.id,
        amount = %amount,
        currency = %currency,
        "NiftiPay pay-link created"
    );

    Ok(Json(ApiResponse::ok(NiftiPayCreateResponse {
        checkout_url,
        reference,
        amount: amount.to_string(),
        currency,
        order_number: order.order_number,
        network,
        asset,
        expires_at: (chrono::Utc::now() + chrono::Duration::hours(12)).to_rfc3339(),
    })))
}

/// `POST /api/v1/niftipay/payment/verify/{order_id}`
///
/// Server-side status poll against the `NiftiPay` order API; confirms the
/// order through the unified pipeline when `NiftiPay` reports it paid.
pub async fn verify_payment(
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let config = state.config();
    if config.niftipay_api_key.is_empty() {
        return Err(CoreError::NotFound("Payment method not available".into()));
    }

    let row = state
        .niftipay_repo()
        .latest_by_order(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("No NiftiPay payment found for this order".into()))?;

    if row.status == "paid" {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "verified": true,
            "status": "paid",
            "niftipay_order_id": row.niftipay_order_id,
        }))));
    }

    let client = crate::http_client::build_http_client();
    let check_url = format!(
        "{}/api/orders/{}",
        config.niftipay_api_base, row.niftipay_order_id
    );

    let resp = client
        .get(&check_url)
        .header("x-api-key", &config.niftipay_api_key)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("NiftiPay status check failed: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        tracing::warn!(status = %status, body = %body, "NiftiPay status check returned non-200");
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "verified": false,
            "status": "unknown",
            "message": "Could not verify payment status. Please contact support if you have paid."
        }))));
    }

    let nifti_resp: serde_json::Value = resp.json().await.map_err(|e| {
        CoreError::Internal(anyhow::anyhow!("Failed to parse NiftiPay status: {e}"))
    })?;

    let nifti_status = nifti_resp["order"]["status"].as_str().unwrap_or("unknown");
    tracing::info!(order_id = %order_id, niftipay_status = %nifti_status, "NiftiPay status check");

    if niftipay_status_is_paid(nifti_status) {
        state
            .niftipay_repo()
            .update_payment_status(row.id, "paid", Some(chrono::Utc::now()))
            .await?;
        if let Err(e) =
            crate::services::payment_pipeline::confirm_payment(&state, order_id, "NiftiPay").await
        {
            tracing::error!(error = %e, order_id = %order_id, "NiftiPay verify confirm_payment failed");
        }
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "verified": true,
            "status": "paid",
            "niftipay_order_id": row.niftipay_order_id,
        }))));
    }

    if niftipay_status_is_terminal_failure(nifti_status) {
        state
            .niftipay_repo()
            .update_payment_status(row.id, &nifti_status.to_ascii_lowercase(), None)
            .await?;
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "verified": false,
        "status": nifti_status,
        "niftipay_order_id": row.niftipay_order_id,
    }))))
}

/// Status snapshot for the frontend poll endpoint.
pub type NiftiPayStatusResponse = ecom_db::repositories::niftipay_repo::NiftiPayStatusRow;

/// `GET /api/v1/niftipay/status/{order_id}`
pub async fn get_status(
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<NiftiPayStatusResponse>>, CoreError> {
    let row = state
        .niftipay_repo()
        .get_status_by_order(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("No NiftiPay payment found for this order".into()))?;

    Ok(Json(ApiResponse::ok(row)))
}

/// Raw webhook envelope — `event` plus an order object whose shape differs
/// between crypto and fiat payloads, so it is kept as raw JSON.
#[derive(Debug, Deserialize)]
pub struct WebhookEnvelope {
    pub event: String,
    #[serde(default)]
    pub order: Option<serde_json::Value>,
}

/// `POST /api/v1/niftipay/webhook`
///
/// `NiftiPay` forces the registered webhook path to end in
/// `/niftipay/webhook`; registering `https://api.<host>/api/v1` lands here.
#[allow(clippy::too_many_lines)]
pub async fn webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    type HmacSha256 = Hmac<Sha256>;

    let webhook_secret = &state.config().niftipay_webhook_secret;
    if webhook_secret.is_empty() {
        tracing::error!(
            "NiftiPay webhook received but NIFTIPAY_WEBHOOK_SECRET is not configured — REJECTED"
        );
        return Err(CoreError::BadRequest(
            "NiftiPay webhook secret not configured".into(),
        ));
    }

    let ts_header = headers
        .get("x-timestamp")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let sig_header = headers
        .get("x-signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    // Replay protection: reject timestamps older/newer than 5 minutes.
    let ts: i64 = ts_header.parse().unwrap_or(0);
    let now = chrono::Utc::now().timestamp();
    if ts == 0 || (now - ts).abs() > 300 {
        tracing::warn!(ts = %ts_header, "NiftiPay webhook timestamp outside replay window — REJECTED");
        return Err(CoreError::Unauthorized);
    }

    // Signature: HMAC_SHA256(secret, "{ts}.{raw_body}"), hex, "v1=" prefix.
    if !sig_header.starts_with("v1=") {
        tracing::warn!("NiftiPay webhook signature missing v1= prefix — REJECTED");
        return Err(CoreError::Unauthorized);
    }

    let mut mac = HmacSha256::new_from_slice(webhook_secret.as_bytes())
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid webhook secret length")))?;
    mac.update(ts_header.as_bytes());
    mac.update(b".");
    mac.update(&body_bytes);
    let computed = hex::encode(mac.finalize().into_bytes());

    if !constant_time_eq::constant_time_eq(computed.as_bytes(), &sig_header.as_bytes()[3..]) {
        tracing::error!(
            header_present = !sig_header.is_empty(),
            computed_len = computed.len(),
            "NiftiPay webhook signature mismatch — delivery REJECTED"
        );
        return Err(CoreError::Unauthorized);
    }

    let body: WebhookEnvelope = serde_json::from_slice(&body_bytes)
        .map_err(|_| CoreError::BadRequest("Invalid webhook payload".into()))?;

    tracing::info!(event = %body.event, "NiftiPay webhook received");

    Box::pin(process_webhook(state, body)).await
}

/// Handle a signature-verified webhook. Returns 200 for every recognised
/// envelope so `NiftiPay` stops retrying; internal failures are logged and
/// left to the verify endpoint / reconciliation to repair.
async fn process_webhook(
    state: AppState,
    body: WebhookEnvelope,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    // Ramp-lifecycle events are informational; the core `paid` event is the
    // fulfilment trigger.
    if body.event.starts_with("ramping.") || body.event == "test" || body.event == "pending" {
        return Ok(Json(ApiResponse::ok(serde_json::json!({ "ok": true }))));
    }

    let order_json = body.order.clone().unwrap_or(serde_json::Value::Null);
    let niftipay_order_id = order_json["id"]
        .as_str()
        .or_else(|| order_json["orderId"].as_str())
        .unwrap_or("")
        .to_string();
    let reference = order_json["reference"]
        .as_str()
        .or_else(|| order_json["merchantReference"].as_str())
        .unwrap_or("")
        .to_string();

    // Locate our payment row: by NiftiPay order id first, then reference.
    let repo = state.niftipay_repo();
    let located = if niftipay_order_id.is_empty() {
        None
    } else {
        repo.find_by_niftipay_order_id(&niftipay_order_id).await?
    };
    let located = match located {
        Some(found) => Some(found),
        None if !reference.is_empty() => repo.find_by_reference(&reference).await?,
        None => None,
    };

    let Some((payment_id, order_id, current_status)) = located else {
        tracing::warn!(
            event = %body.event,
            niftipay_order_id = %niftipay_order_id,
            reference = %reference,
            "NiftiPay webhook for unknown payment — ignored"
        );
        return Ok(Json(ApiResponse::ok(serde_json::json!({ "ok": true }))));
    };

    match body.event.as_str() {
        "paid" => {
            repo.update_payment_status(payment_id, "paid", Some(chrono::Utc::now()))
                .await?;
            // Idempotent: already-confirmed orders short-circuit inside the
            // pipeline, so duplicate deliveries are harmless.
            if let Err(e) =
                crate::services::payment_pipeline::confirm_payment(&state, order_id, "NiftiPay")
                    .await
            {
                tracing::error!(
                    error = %e,
                    order_id = %order_id,
                    "NiftiPay webhook confirm_payment failed"
                );
            }
        }
        "cancelled" | "expired" => {
            repo.update_payment_status(payment_id, &body.event, None)
                .await?;
            if let Err(e) = state.stock_service().release_reservation(order_id).await {
                tracing::warn!(
                    error = %e,
                    order_id = %order_id,
                    "Failed to release stock on NiftiPay payment {}",
                    body.event
                );
            }
        }
        "underpaid" => {
            tracing::warn!(
                order_id = %order_id,
                niftipay_order_id = %niftipay_order_id,
                "NiftiPay underpaid event — review in NiftiPay dashboard"
            );
        }
        "refunded" => {
            repo.update_payment_status(payment_id, "refunded", None)
                .await?;
            notify_admin(&state, &format!(
                "↩️ *NiftiPay refund detected*\n\n*Order:* `{reference}` was refunded at NiftiPay. Process the refund in the admin panel."
            ))
            .await;
        }
        "chargeback" | "risk_alert" => {
            notify_admin(&state, &format!(
                "🚨 *NiftiPay {}*\n\n*Order reference:* `{}`\n\nReview the NiftiPay dashboard and consider holding fulfilment.",
                body.event,
                reference
            ))
            .await;
        }
        "payout_upcoming" | "payout_sent" => {
            tracing::info!(event = %body.event, "NiftiPay payout lifecycle event");
        }
        other => {
            tracing::debug!(event = %other, current_status = %current_status, "Unhandled NiftiPay event");
        }
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({ "ok": true }))))
}

/// Best-effort Telegram ping to the ops channel.
async fn notify_admin(state: &AppState, message: &str) {
    let brand = state.brand_config();
    if brand.server.telegram_bot_token.is_empty() || brand.server.telegram_chat_id.is_empty() {
        return;
    }
    if let Err(e) = crate::services::telegram::send_telegram_notification(
        &brand.server.telegram_bot_token,
        &brand.server.telegram_chat_id,
        message,
    )
    .await
    {
        tracing::warn!(error = %e, "niftipay: Telegram admin ping failed");
    }
}

#[cfg(test)]
mod vocab_tests {
    use super::{niftipay_status_is_paid, niftipay_status_is_terminal_failure};

    #[test]
    fn paid_vocabulary_matches_any_casing() {
        for s in ["paid", "Paid", "PAID", "complete", "Completed", "COMPLETED"] {
            assert!(niftipay_status_is_paid(s), "{s} should be paid");
        }
    }

    #[test]
    fn non_paid_statuses_rejected() {
        for s in ["pending", "processing", "new", "unknown", "", "underpaid"] {
            assert!(!niftipay_status_is_paid(s), "{s} should NOT be paid");
        }
    }

    #[test]
    fn terminal_failure_vocabulary() {
        for s in ["cancelled", "Canceled", "expired", "declined", "refunded"] {
            assert!(
                niftipay_status_is_terminal_failure(s),
                "{s} should be terminal failure"
            );
        }
        for s in ["paid", "pending", "processing", "complete"] {
            assert!(
                !niftipay_status_is_terminal_failure(s),
                "{s} should NOT be terminal failure"
            );
        }
    }
}
