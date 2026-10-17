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

/// Whether a Fena status string (any casing, from API or webhook) means
/// the payment succeeded and money has moved.
#[must_use]
pub fn fena_status_is_paid(status: &str) -> bool {
    matches!(
        status.to_ascii_lowercase().as_str(),
        "paid" | "completed" | "success" | "succeeded" | "settled"
    )
}

/// Whether a Fena status string is a definitive terminal failure (money
/// will never arrive; stock reservation should be released).
#[must_use]
pub fn fena_status_is_terminal_failure(status: &str) -> bool {
    matches!(
        status.to_ascii_lowercase().as_str(),
        "failed" | "expired" | "cancelled" | "canceled" | "rejected"
    )
}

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

    // NEWEST payment row only — historical rows for retried checkouts are
    // stale and must never be status-checked (indeterminate-row bug fix).
    let row = repo
        .latest_by_order(order_id)
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("DB error: {e}")))?;
    let payment =
        row.ok_or_else(|| CoreError::NotFound("No Fena payment found for this order".into()))?;
    let (payment_id, fena_payment_id, db_status) =
        (payment.id, payment.fena_payment_id, payment.status);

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

    // Fena API nests data under "data" key.
    let data = &fena_resp["data"];

    // Primary indicator: isFullyPaid boolean.
    let is_fully_paid = data["isFullyPaid"].as_bool().unwrap_or(false);

    // Secondary indicator: status field + paidAmount.
    let fena_status = data["status"].as_str().unwrap_or("unknown");

    let paid_amount = data["paidAmount"].as_str().unwrap_or("0.00");
    let paid_decimal: rust_decimal::Decimal = paid_amount.parse().unwrap_or_default();
    // A non-zero paidAmount must ALSO cover the expected amount: treating any
    // partial payment as fully paid confirmed £200 orders on £0.01 transfers.
    // isFullyPaid / terminal paid statuses remain authoritative on their own.
    let paid_covers_order = paid_decimal >= payment.amount;

    let is_paid = is_fully_paid
        || fena_status_is_paid(fena_status)
        || (paid_decimal > rust_decimal::Decimal::ZERO && paid_covers_order);

    if is_paid && db_status != "paid" {
        // Mark payment as paid in DB
        repo.update_payment_status(payment_id, "paid", Some(chrono::Utc::now()))
            .await?;

        // Use unified payment confirmation pipeline (idempotent, sends
        // payment-received email + branded invoice).
        if let Err(e) =
            crate::services::payment_pipeline::confirm_payment(&state, order_id, "Fena").await
        {
            tracing::error!(error = %e, order_id = %order_id, "Fena confirm_payment failed");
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

    let order = state
        .order_repo()
        .find_by_id(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    let order_token = order.secure_token;

    let (fena_payment_id, checkout_url) = if config.fena_api_key.is_empty() {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "Pay by Bank is not configured. Please use Cryptocurrency or Direct Debit."
        )));
    } else {
        // Circuit breaker: fail fast if Fena has been failing repeatedly.
        if let Some(cb) = state.circuit_breakers().for_provider("fena")
            && !cb.allow()
        {
            tracing::warn!(
                state = cb.state_str(),
                "Fena circuit breaker open — failing fast"
            );
            return Err(CoreError::BadRequest(
                "Pay by Bank is temporarily unavailable. Please use Cryptocurrency or Direct Debit.".into(),
            ));
        }

        // Real Fena API call.
        // API: POST https://epos.api.prod-gcp.fena.co/open/payments/single/create-and-process
        // Auth: integration-id + secret-key headers
        let client = crate::http_client::build_http_client();
        let api_url = format!(
            "{}/open/payments/single/create-and-process",
            config.fena_api_base
        );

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
                "customRedirectUrl": format!("{}/payment/fena/complete?order_id={}&token={}", config.public_base_url, order_id, order_token),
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
        let hashed_id = url.rsplit('=').next().unwrap_or("").to_string();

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
        // Loud on purpose: if Fena's real scheme differs from our assumed
        // X-Fena-Signature HMAC contract, every delivery lands here — that
        // must be visible in logs/Sentry, not a silent 401.
        tracing::error!(
            header_present = !signature_header.is_empty(),
            header_len = signature_header.len(),
            computed_len = computed.len(),
            "Fena webhook signature mismatch — delivery REJECTED. If this repeats,              Fena's signing scheme differs from the assumed X-Fena-Signature              HMAC-SHA256(raw body, FENA_WEBHOOK_SECRET, hex) contract; check              their webhook documentation."
        );
        return Err(CoreError::Unauthorized);
    }

    let payload_str = std::str::from_utf8(&body_bytes)
        .map_err(|_| CoreError::BadRequest("Invalid webhook payload".into()))?
        .to_string();
    let body: WebhookPayload = serde_json::from_slice(&body_bytes)
        .map_err(|_| CoreError::BadRequest("Invalid webhook payload".into()))?;

    Box::pin(process_webhook(state, body, &payload_str)).await
}

async fn process_webhook(
    state: AppState,
    body: WebhookPayload,
    payload_str: &str,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.fena_repo();

    let (payment_id, order_id, _current_status) = repo
        .find_by_fena_payment_id(&body.fena_payment_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Fena payment not found".into()))?;

    // ── Event receipt (RESEARCH_LOOP cycle 3, iteration 1) ──────────────
    // Claimed AFTER the payment lookup so an early webhook for a payment
    // we have not persisted yet is not permanently deduped, and BEFORE the
    // effects so a replay cannot double-run them. Released on failure so
    // Fena's retry re-processes the event (Omni.Webhook).
    let event_id = format!("{}:{}", body.fena_payment_id, body.status);
    match crate::routes::webhook_ledger::claim(state.pool(), "fena", &event_id, payload_str).await {
        Ok(crate::routes::webhook_ledger::Claim::AlreadyClaimed) => {
            tracing::debug!(event_id = %event_id, "Fena webhook replay — ledger ack, skipping");
            return Ok(Json(ApiResponse::ok(serde_json::json!({
                "ok": true,
                "replay": true,
            }))));
        }
        Ok(crate::routes::webhook_ledger::Claim::Acquired) => {}
        Err(e) => {
            tracing::warn!(error = %e, "Fena webhook ledger unavailable — refusing delivery");
            return Err(CoreError::Internal(anyhow::anyhow!(
                "webhook ledger unavailable"
            )));
        }
    }

    repo.update_payment_status(payment_id, &body.status, body.paid_at)
        .await?;

    if fena_status_is_paid(&body.status) {
        // Unified payment confirmation (idempotent — handles email + invoice).
        if let Err(e) =
            crate::services::payment_pipeline::confirm_payment(&state, order_id, "Fena").await
        {
            tracing::error!(error = %e, order_id = %order_id, "Fena webhook confirm_payment failed");
            // Release the claim and fail the delivery: a customer paid and
            // the order is still unpaid — Fena must redeliver.
            release_claim(&state, &event_id).await;
            return Err(CoreError::Internal(anyhow::anyhow!(
                "Fena webhook processing failed: {e}"
            )));
        }
    } else if fena_status_is_terminal_failure(&body.status) {
        // Release stock reservation on payment failure.
        if let Err(e) = state.stock_service().release_reservation(order_id).await {
            tracing::warn!(error = %e, order_id = %order_id, "Failed to release stock on Fena payment {}", body.status);
        }
        tracing::info!(order_id = %order_id, status = %body.status, "Fena payment failed/expired — stock released");
    } else {
        tracing::debug!(status = %body.status, order_id = %order_id, "Fena webhook: non-final status");
    }

    if let Err(e) =
        crate::routes::webhook_ledger::mark_processed(state.pool(), "fena", &event_id).await
    {
        // The event WAS processed; a 5xx would replay it, and replay is a
        // ledger no-op — so log rather than fail the delivery.
        tracing::warn!(error = %e, "Fena webhook processed but mark_processed failed");
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "ok": true,
    }))))
}

/// Drop a webhook claim after a failed attempt so the provider's retry
/// re-processes the event instead of colliding with its own receipt.
async fn release_claim(state: &AppState, event_id: &str) {
    if let Err(e) = crate::routes::webhook_ledger::release(state.pool(), "fena", event_id).await {
        tracing::error!(error = %e, "failed to release Fena webhook claim");
    }
}

#[cfg(test)]
mod vocab_tests {
    use super::fena_status_is_paid;
    use super::fena_status_is_terminal_failure;

    #[test]
    fn paid_vocabulary_matches_any_casing() {
        for s in [
            "paid",
            "Paid",
            "PAID",
            "completed",
            "Completed",
            "success",
            "succeeded",
            "settled",
        ] {
            assert!(fena_status_is_paid(s), "{s} should be paid");
        }
    }

    #[test]
    fn non_paid_statuses_rejected() {
        for s in ["pending", "processing", "unknown", "", "partially_paid"] {
            assert!(!fena_status_is_paid(s), "{s} should NOT be paid");
        }
    }

    #[test]
    fn terminal_failure_vocabulary() {
        for s in [
            "failed",
            "Failed",
            "expired",
            "cancelled",
            "Canceled",
            "rejected",
        ] {
            assert!(
                fena_status_is_terminal_failure(s),
                "{s} should be terminal failure"
            );
        }
        for s in ["paid", "pending", "processing"] {
            assert!(
                !fena_status_is_terminal_failure(s),
                "{s} should NOT be terminal failure"
            );
        }
    }
}
