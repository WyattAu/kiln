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

/// Minor-unit factor for the charge currencies Wallid supports here
/// (GBP, EUR — both 2-decimal). Amounts are always sent in minor units.
const MINOR_UNIT_FACTOR: i64 = 100;

/// Derive the Wallid charge for an order: `(currency, amount_minor)`.
///
/// Wallid is the EUR rail. EUR-display orders are charged their locked
/// `display_total` — the exact price the customer saw at checkout (the
/// merchant absorbs the Monzo EUR→GBP conversion fee as margin). All other
/// orders are converted GBP→EUR at today's snapshot rate, so the charge is
/// always fresh and never stale-locked.
///
/// Pure and unit-tested. `eur_rate` is the GBP→EUR reference rate from
/// `fx_rates_repo().find_today("EUR")` (same direction `orders.rs` uses:
/// `display_total = total × rate`).
fn wallid_charge(
    total: rust_decimal::Decimal,
    display_total: rust_decimal::Decimal,
    display_currency: &str,
    eur_rate: rust_decimal::Decimal,
) -> (String, i64) {
    let eur_amount = if display_currency.eq_ignore_ascii_case("EUR") {
        display_total
    } else {
        (total * eur_rate).round_dp(2)
    };
    let amount_minor = (eur_amount * rust_decimal::Decimal::from(MINOR_UNIT_FACTOR))
        .round()
        .to_i64()
        .unwrap_or(0);
    ("EUR".to_string(), amount_minor)
}

/// A webhook event's echoed `amount`/`currency` must match what we charged.
/// Absent event fields (`None`) skip that check — Wallid may omit them.
fn webhook_charge_matches(
    event_amount: Option<i64>,
    event_currency: Option<&str>,
    stored_amount: i64,
    stored_currency: &str,
) -> bool {
    let amount_ok = event_amount.is_none_or(|a| a == stored_amount);
    let currency_ok = event_currency.is_none_or(|c| c.eq_ignore_ascii_case(stored_currency));
    amount_ok && currency_ok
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

    // Wallid is the EUR rail. EUR-display orders are charged their locked
    // display_total; everything else is converted GBP→EUR at today's rate.
    let eur_rate = state
        .fx_rates_repo()
        .find_today("EUR")
        .await?
        .map(|s| s.rate)
        .ok_or_else(|| {
            CoreError::Validation(
                "No FX rate available for EUR today. Please try again later.".into(),
            )
        })?;
    let (charge_currency, amount_minor) = wallid_charge(
        order.total,
        order.display_total,
        &order.display_currency,
        eur_rate,
    );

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

        // Basic Auth: username = WALLID_API_KEY (KeyId), password =
        // WALLID_API_SECRET (KeySecret). These are separate credentials
        // from the webhook secret — fail loudly rather than falling back.
        let shipping_country = order
            .shipping_address
            .as_ref()
            .and_then(|a| a.get("country"))
            .and_then(|c| c.as_str())
            .unwrap_or("GB");

        let resp = client
            .post(&api_url)
            .basic_auth(&config.wallid_api_key, Some(&config.wallid_api_secret))
            .json(&serde_json::json!({
                "order_id": order.order_number,
                "amount": amount_minor,
                "currency": charge_currency,
                "success_url": format!("{}/payment/wallid/complete?order_id={}&token={}", config.public_base_url, order.id, order.secure_token),
                "fail_url": format!("{}/payment/wallid/failed?order_id={}&token={}", config.public_base_url, order.id, order.secure_token),
                "customer_email": order.email,
                // Localise the Wallid-hosted checkout page.
                "locale": order.locale,
                "country": shipping_country,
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

    // Store in database (currency recorded so webhook charge validation
    // can compare the event's amount/currency against what we charged).
    state
        .wallid_repo()
        .create(
            body.order_id,
            wallid_payment_id.as_deref(),
            amount_minor,
            &charge_currency,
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
    /// Echoed charge amount in minor units — used for charge validation.
    #[serde(default)]
    amount: Option<i64>,
    /// Echoed ISO 4217 charge currency — used for charge validation.
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    occurred_at: Option<chrono::DateTime<chrono::Utc>>,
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
    // Fail-closed signature verification. An empty secret must NEVER mean
    // "accept unsigned webhooks": an unsigned SUCCESS event naming a known
    // api_payment_id (returned to the payer at payment creation) would mark
    // an order paid without payment.
    let config = state.config();
    if config.wallid_webhook_secret.is_empty() {
        tracing::error!(
            "Wallid webhook rejected: WALLID_WEBHOOK_SECRET is not configured \
             (fail-closed — set the secret or disable the wallid provider)"
        );
        return Err(CoreError::Internal(anyhow::anyhow!(
            "Webhook not configured",
        )));
    }
    if let Err(e) = verify_wallid_signature(&headers, &body, &config.wallid_webhook_secret) {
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
            occurred_at = ?event.occurred_at,
            "Wallid webhook event received"
        );

        match event.status.as_str() {
            "SUCCESS" => {
                // Charge validation: the echoed amount/currency must match
                // what we charged. A mismatch means misattribution — log
                // and skip rather than confirm the wrong order.
                if let Some(payment) = state
                    .wallid_repo()
                    .find_by_wallid_id(&event.api_payment_id)
                    .await?
                    && !webhook_charge_matches(
                        event.amount,
                        event.currency.as_deref(),
                        payment.amount,
                        &payment.currency,
                    )
                {
                    tracing::warn!(
                        payment_id = %event.api_payment_id,
                        event_amount = ?event.amount,
                        stored_amount = payment.amount,
                        event_currency = ?event.currency,
                        stored_currency = %payment.currency,
                        "Wallid webhook amount/currency mismatch — skipping confirmation"
                    );
                    continue;
                }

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
                        // The customer paid the exact quoted amount in a
                        // redirect flow — by the time this webhook lands the
                        // money is already received. Use the allow-drift
                        // pipeline: the ±2% FX check is log-only, so a paid
                        // EUR order can never strand in pending_payment.
                        if let Err(e) =
                            crate::services::payment_pipeline::confirm_payment_allow_drift(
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

/// POST /api/v1/wallid/verify/{order_id}
///
/// Called by the `/payment/wallid/complete` page when the webhook hasn't
/// landed within a few seconds (the Wallid docs' own resilience checklist:
/// "for resilience, poll `GET /status` if a webhook was not received within
/// a reasonable window"). Mirrors `fena::verify_payment`.
///
/// Calls the Wallid public status API for the stored `api_payment_id`; on
/// `SUCCESS` it confirms the order through the same allow-drift pipeline as
/// the webhook. Idempotent — safe to call repeatedly.
pub async fn verify_payment(
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    // Feature-flag guard — 404 if Wallid is disabled.
    crate::payment_guard::require_provider(&state, "wallid")?;

    let payment = state
        .wallid_repo()
        .find_by_order_id(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("No Wallid payment for this order".into()))?;

    // Already completed via webhook — make sure the order itself is paid
    // (the webhook may have marked the payment before confirming the order).
    if payment.status == "completed" {
        if order_is_pending(&state, order_id).await? {
            let _ = crate::services::payment_pipeline::confirm_payment_allow_drift(
                &state, order_id, "Wallid",
            )
            .await;
        }
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "verified": true,
            "status": "completed",
        }))));
    }

    let Some(api_payment_id) = payment.wallid_payment_id else {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "verified": false,
            "status": payment.status,
            "message": "Payment session has no Wallid id yet.",
        }))));
    };

    let config = state.config();
    let base_url = if config.wallid_api_base.is_empty() {
        "https://payment-api.wallid.co/api/payment-gw/v1".to_string()
    } else {
        config.wallid_api_base.clone()
    };

    let client = crate::http_client::build_http_client();
    let resp = client
        .get(format!("{base_url}/status"))
        .query(&[("apiPaymentId", api_payment_id.as_str())])
        .basic_auth(&config.wallid_api_key, Some(&config.wallid_api_secret))
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Wallid status check failed: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        tracing::warn!(status = %status, body = %body, "Wallid status check returned non-200");
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "verified": false,
            "status": "unknown",
            "message": "Could not verify payment status. Please contact support if you have paid."
        }))));
    }

    let wallid_resp: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Failed to parse Wallid status: {e}")))?;
    let status = wallid_resp["status"].as_str().unwrap_or("unknown");
    tracing::info!(order_id = %order_id, wallid_status = %status, "Wallid status check");

    let is_paid = status.eq_ignore_ascii_case("SUCCESS");
    if is_paid {
        let _ = state
            .wallid_repo()
            .mark_completed(&api_payment_id, None)
            .await;
        if order_is_pending(&state, order_id).await? {
            let _ = crate::services::payment_pipeline::confirm_payment_allow_drift(
                &state, order_id, "Wallid",
            )
            .await;
        }
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "verified": is_paid,
        "status": status,
        "wallid_payment_id": api_payment_id,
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

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    #[test]
    fn wallid_charge_uses_locked_display_total_for_eur_orders() {
        // £100.00 at a locked 1.20 → €120.00 → 12000 cents.
        // The today-rate (1.17) must be ignored for EUR-display orders.
        let (currency, minor) = wallid_charge(
            Decimal::new(10000, 2),
            Decimal::new(12000, 2),
            "EUR",
            Decimal::new(11700, 4),
        );
        assert_eq!(currency, "EUR");
        assert_eq!(minor, 12000);
    }

    #[test]
    fn wallid_charge_converts_gbp_at_current_rate_for_non_eur_orders() {
        // £100.00 × 1.17 → €117.00 → 11700 cents.
        let (currency, minor) = wallid_charge(
            Decimal::new(10000, 2),
            Decimal::ZERO,
            "GBP",
            Decimal::new(11700, 4),
        );
        assert_eq!(currency, "EUR");
        assert_eq!(minor, 11700);
    }

    #[test]
    fn wallid_charge_rounds_converted_cents_to_nearest() {
        // £99.99 × 1.2345 = 123.437… → €123.44 → 12344 cents (rounded, not
        // truncated — a plain to_i64 on the product would give 12343).
        let (_, minor) = wallid_charge(
            Decimal::new(9999, 2),
            Decimal::ZERO,
            "USD",
            Decimal::new(12345, 4),
        );
        assert_eq!(minor, 12344);
    }

    #[test]
    fn webhook_charge_match_validates_amount_and_currency() {
        // Exact echo → match.
        assert!(webhook_charge_matches(
            Some(12000),
            Some("EUR"),
            12000,
            "eur"
        ));
        // Currency is case-insensitive against the stored lowercase value.
        assert!(webhook_charge_matches(
            Some(12000),
            Some("EUR"),
            12000,
            "eur"
        ));
        // Absent event fields skip the check.
        assert!(webhook_charge_matches(None, None, 12000, "eur"));
        // Amount mismatch → reject.
        assert!(!webhook_charge_matches(
            Some(12001),
            Some("EUR"),
            12000,
            "eur"
        ));
        // Currency mismatch → reject.
        assert!(!webhook_charge_matches(
            Some(12000),
            Some("GBP"),
            12000,
            "eur"
        ));
    }
}
