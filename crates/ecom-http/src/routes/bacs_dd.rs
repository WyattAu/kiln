//! Bacs Direct Debit routes — provider-agnostic UK DD bureau integration.
//!
//! Supports any Bacs-approved DD provider (SmartDebit, London & Zurich, etc.)
//! via configurable API base URL and key.
//!
//! - `GET  /api/v1/bacs-dd/status/{order_id}` — payment status.
//! - `POST /api/v1/bacs-dd/webhook` — provider webhook handler.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use ecom_core::order_status::OrderStatus;
use ecom_core::{ApiResponse, CoreError};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

use crate::state::AppState;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Serialize)]
pub struct BacsDdStatusResponse {
    pub status: String,
    pub charge_date: Option<chrono::NaiveDate>,
    pub cleared_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// GET /api/v1/bacs-dd/status/{order_id}
pub async fn payment_status(
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<BacsDdStatusResponse>>, CoreError> {
    let repo = state.bacs_dd_repo();

    let payment = repo
        .find_by_order_id(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("No Bacs DD payment for this order".into()))?;

    Ok(Json(ApiResponse::ok(BacsDdStatusResponse {
        status: payment.status,
        charge_date: payment.charge_date,
        cleared_at: payment.cleared_at,
    })))
}

#[derive(Debug, Deserialize)]
pub struct BacsDdWebhookPayload {
    pub provider_payment_id: String,
    pub status: String,
    pub failure_reason: Option<String>,
}

/// POST /api/v1/bacs-dd/webhook — provider webhook handler.
///
/// Accepts webhooks from any Bacs DD provider. The payload must contain:
/// - `provider_payment_id`: the provider's transaction reference
/// - `status`: "cleared" | "failed" | "submitted"
/// - `failure_reason`: optional reason for failure
///
/// HMAC-SHA256 signature verification via BACS_DD_WEBHOOK_SECRET.
/// Lifecycle-checked paid-marking for a bank-rail webhook: a late
/// confirmation after the order moved on (shipped, refunded) must not drag
/// the order backward to `paid`. `Ok(false)` = the lifecycle refused (the
/// caller skips dependent side effects); `Err` = infrastructure failure.
async fn mark_order_paid_checked(state: &AppState, order_id: Uuid) -> Result<bool, CoreError> {
    match state
        .order_repo()
        .update_status_checked(order_id, OrderStatus::Paid)
        .await
    {
        Ok(true) => {
            tracing::info!(order_id = %order_id, "Bacs DD payment cleared — order marked paid");
            Ok(true)
        }
        Ok(false) => {
            tracing::warn!(
                order_id = %order_id,
                "Bacs DD confirmation refused by the order lifecycle — order already moved on; skipping paid-marking"
            );
            Ok(false)
        }
        Err(e) => {
            tracing::error!(error = %e, order_id = %order_id, "Bacs DD paid-marking failed");
            Err(CoreError::Internal(e.into()))
        }
    }
}

pub async fn webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, CoreError> {
    let config = state.config();

    // Fail-closed signature verification. An empty secret must NEVER mean
    // "accept unsigned webhooks" — an unsigned `cleared` event would mark
    // real payments as cleared without any provider authentication.
    if config.bacs_dd_webhook_secret.is_empty() {
        tracing::error!(
            "Bacs DD webhook rejected: BACS_DD_WEBHOOK_SECRET is not configured \
             (fail-closed — set the secret or disable the bacs_dd provider)"
        );
        return Err(CoreError::Internal(anyhow::anyhow!(
            "Webhook not configured",
        )));
    }
    {
        let sig = headers
            .get("x-bacs-signature")
            .or_else(|| headers.get("x-signature"))
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| CoreError::BadRequest("Missing signature header".into()))?;

        let payload_str = std::str::from_utf8(&body)
            .map_err(|_| CoreError::BadRequest("Invalid UTF-8".into()))?;

        verify_hmac(&config.bacs_dd_webhook_secret, payload_str, sig)?;
    }

    let payload: BacsDdWebhookPayload = serde_json::from_slice(&body)
        .map_err(|e| CoreError::BadRequest(format!("Invalid JSON: {e}")))?;

    let repo = state.bacs_dd_repo();

    tracing::info!(
        provider_payment_id = %payload.provider_payment_id,
        status = %payload.status,
        "Bacs DD webhook received"
    );

    // ── Event receipt (RESEARCH_LOOP cycle 3, iteration 5) ──────────────
    // Fourth rail to get the claim/commit/abort protocol. Bacs DD's
    // money-critical writes already propagate (the `mark_cleared` CAS makes
    // replays idempotent), but the terminal-failure write was swallowed —
    // and nothing recorded the delivery, so a failed transition could be
    // dropped silently.
    let event_id = format!("{}:{}", payload.provider_payment_id, payload.status);
    if !claim_bacs_event(&state, &event_id, &body).await? {
        tracing::debug!(event_id = %event_id, "Bacs DD webhook replay — ledger ack, skipping");
        return Ok(StatusCode::OK);
    }

    match payload.status.as_str() {
        "cleared" | "paid" | "success" => {
            let updated = repo.mark_cleared(&payload.provider_payment_id).await?;

            if updated {
                // Find the order and mark as paid
                if let Some(payment) = repo
                    .find_by_provider_id(&payload.provider_payment_id)
                    .await?
                {
                    // Lifecycle-checked: a late Bacs confirmation after the
                    // order moved on (shipped, refunded) must not drag the
                    // order backward to `paid`. The invoice only sends when
                    // the transition actually landed.
                    if mark_order_paid_checked(&state, payment.order_id).await? {
                        // Send branded invoice (idempotent)
                        if let Err(e) =
                            crate::invoice::send_invoice_for_order(&state, payment.order_id).await
                        {
                            tracing::warn!(error = %e, "Failed to send invoice after Bacs DD clearance");
                        }
                    }
                }
            }
        }
        "failed" | "bounced" | "rejected" => {
            // Was `let _ =` — a swallowed money-adjacent write. Release the
            // claim and fail the delivery so the provider redelivers.
            if let Err(e) = repo
                .mark_failed(
                    &payload.provider_payment_id,
                    payload.failure_reason.as_deref(),
                )
                .await
            {
                tracing::warn!(
                    error = %e,
                    provider_payment_id = %payload.provider_payment_id,
                    "Bacs DD mark_failed failed — releasing claim for redelivery"
                );
                release_bacs_claim(&state, &event_id).await;
                return Err(CoreError::Internal(anyhow::anyhow!(
                    "Bacs DD webhook processing failed: {e}"
                )));
            }

            tracing::warn!(
                provider_payment_id = %payload.provider_payment_id,
                reason = ?payload.failure_reason,
                "Bacs DD payment failed"
            );
        }
        "submitted" => {
            let _ = repo.mark_submitted(&payload.provider_payment_id).await;
        }
        _ => {
            tracing::debug!(status = %payload.status, "Unknown Bacs DD webhook status — ignoring");
        }
    }

    if let Err(e) =
        crate::routes::webhook_ledger::mark_processed(state.pool(), "bacs_dd", &event_id).await
    {
        // The event WAS processed; a 5xx would replay it, and replay is a
        // ledger no-op — so log rather than fail the delivery.
        tracing::warn!(error = %e, "Bacs DD webhook processed but mark_processed failed");
    }

    Ok(StatusCode::OK)
}

/// Claim an inbound Bacs DD event in the durable receipt ledger.
///
/// `Ok(true)` means this delivery owns processing; `Ok(false)` means the
/// event was already claimed (a replay). A ledger failure is an error:
/// processing without a receipt is the at-most-once failure the ledger
/// exists to prevent.
async fn claim_bacs_event(
    state: &AppState,
    event_id: &str,
    body: &[u8],
) -> Result<bool, CoreError> {
    match crate::routes::webhook_ledger::claim(
        state.pool(),
        "bacs_dd",
        event_id,
        std::str::from_utf8(body).unwrap_or_default(),
    )
    .await
    {
        Ok(crate::routes::webhook_ledger::Claim::Acquired) => Ok(true),
        Ok(crate::routes::webhook_ledger::Claim::AlreadyClaimed) => Ok(false),
        Err(e) => {
            tracing::warn!(error = %e, "Bacs DD webhook ledger unavailable — refusing delivery");
            Err(CoreError::Internal(anyhow::anyhow!(
                "webhook ledger unavailable"
            )))
        }
    }
}

/// Drop a webhook claim after a failed attempt so the provider's
/// redelivery re-processes the event instead of colliding with its own
/// receipt.
async fn release_bacs_claim(state: &AppState, event_id: &str) {
    if let Err(e) = crate::routes::webhook_ledger::release(state.pool(), "bacs_dd", event_id).await
    {
        tracing::error!(error = %e, "failed to release Bacs DD webhook claim");
    }
}

fn verify_hmac(secret: &str, payload: &str, signature: &str) -> Result<(), CoreError> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid HMAC key")))?;
    mac.update(payload.as_bytes());

    let expected: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .fold(String::new(), |mut acc, b| {
            let _ = std::fmt::Write::write_fmt(&mut acc, format_args!("{b:02x}"));
            acc
        });

    if expected.len() == signature.len()
        && expected
            .as_bytes()
            .iter()
            .zip(signature.as_bytes().iter())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
    {
        Ok(())
    } else {
        Err(CoreError::BadRequest("Invalid Bacs DD signature".into()))
    }
}
