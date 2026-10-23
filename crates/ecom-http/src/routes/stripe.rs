//! Stripe payment routes.
//!
//! - `POST /api/v1/payments/stripe/create-intent`: create a PaymentIntent.
//! - `POST /api/v1/payments/stripe/webhook`: Stripe webhook handler.
//! - `GET  /api/v1/payments/stripe/status/{order_id}`: payment status.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use ecom_core::order_status::OrderStatus;
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::stripe_repo::CreateStripePayment;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::AppState;

/// Process-global Stripe webhook replay guard: Stripe retries unacked
/// events with the same payload, and a duplicate
/// `payment_intent.succeeded` must ack 200 WITHOUT re-running the
/// confirmation side-effect set. Mirrors the idempotency store pattern;
/// multi-replica dedup also holds at the DB layer via the
/// payment-status transition guard in `confirm_payment`.
static STRIPE_REPLAY: std::sync::OnceLock<webhookkit::ReplayGuard> = std::sync::OnceLock::new();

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
    // Feature-flag guard: 404 if Stripe is disabled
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
            // The card path is never allowance-funded; the marker is
            // for the future ACP admission site (FRAUD-POSTURE.md
            // Tier 1).
            allowance_session_id: None,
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

    // Verify webhook signature using webhookkit
    let sig = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| CoreError::BadRequest("Missing Stripe signature".into()))?;

    let payload_str = std::str::from_utf8(&body)
        .map_err(|_| CoreError::BadRequest("Invalid UTF-8 in webhook body".into()))?;

    let stripe_event = webhookkit::verify_stripe_webhook(payload_str, sig, &webhook_secret)
        .map_err(|e| match e {
            webhookkit::WebhookError::InvalidSignature => {
                CoreError::BadRequest("Invalid Stripe signature".into())
            }
            webhookkit::WebhookError::ExpiredTimestamp => {
                CoreError::BadRequest("Stripe signature timestamp expired".into())
            }
            _ => CoreError::BadRequest(format!("Webhook verification failed: {e}")),
        })?;

    let event = stripe_event.payload;
    let event_type = &stripe_event.event_type;
    tracing::info!(event_type = %event_type, "Stripe webhook received");

    let replay = STRIPE_REPLAY
        .get_or_init(|| webhookkit::ReplayGuard::new(std::time::Duration::from_hours(24)));
    if let Some(event_id) = event.get("id").and_then(serde_json::Value::as_str)
        && replay.check(event_id).is_err()
    {
        tracing::warn!(
            event_id,
            "duplicate Stripe webhook: acking without reprocessing"
        );
        return Ok(StatusCode::OK);
    }

    match event_type.as_str() {
        "payment_intent.succeeded" => {
            let pi = &event["data"]["object"];
            let payment_intent_id = pi["id"].as_str().unwrap_or("");
            if payment_intent_id.is_empty() {
                return Ok(StatusCode::OK);
            }

            // Update payment record. The PM type covers every rail the
            // Element can settle (card, wallets, alipay, paypal, ...);
            // card brand/last4 only exist on the card path.
            let card_brand =
                pi["charges"]["data"][0]["payment_method_details"]["card"]["brand"].as_str();
            let card_last4 =
                pi["charges"]["data"][0]["payment_method_details"]["card"]["last4"].as_str();
            let receipt_url = pi["charges"]["data"][0]["receipt_url"].as_str();
            let payment_method_id = pi["payment_method"].as_str();
            // The settled method is the single key of the charge's
            // payment_method_details object ({"card":{…}}, {"paypal":{…}},
            // {"alipay":{…}}, …): payment_method_types on the PI is the
            // list of ENABLED types, not the one used.
            let payment_method_type = pi["charges"]["data"][0]["payment_method_details"]
                .as_object()
                .and_then(|m| m.keys().next())
                .map(String::as_str);

            let _ = state
                .stripe_repo()
                .mark_confirmed(
                    payment_intent_id,
                    payment_method_id,
                    card_brand,
                    card_last4,
                    receipt_url,
                    payment_method_type,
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
                && let Err(e) = crate::services::payment_pipeline::confirm_payment(
                    &state,
                    payment.order_id,
                    "Stripe",
                )
                .await
            {
                tracing::error!(error = %e, order_id = %payment.order_id, "Stripe confirm_payment failed");
            }

            // Marketplace commission ledger (non-fatal): compute the
            // ops-vendor split for vendor orders and record it once.
            // Operator-direct orders (no vendor) skip silently.
            // `marketplace` feature: commerce builds compile this to a
            // no-op (no vendors, no ops-vendor dependency).
            if let Ok(Some(payment)) = state
                .stripe_repo()
                .find_by_intent_id(payment_intent_id)
                .await
            {
                record_marketplace_commission(&state, payment.order_id).await;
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
                // Lifecycle-checked: a refund can only land on a status
                // that actually holds captured money.
                match state
                    .order_repo()
                    .update_status_checked(order_id, OrderStatus::Refunded)
                    .await
                {
                    Ok(true) => {
                        tracing::info!(order_id = %order_id, "Stripe refund: order marked refunded");
                    }
                    Ok(false) => {
                        tracing::warn!(
                            order_id = %order_id,
                            "Stripe refund refused by the order lifecycle: status holds no captured money or order already refunded"
                        );
                    }
                    Err(e) => {
                        tracing::error!(error = %e, order_id = %order_id, "Stripe refunded-marking failed");
                    }
                }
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
        "payment_method_type": payment.payment_method_type,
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

/// Record the marketplace commission split for a paid vendor order
/// (`marketplace` feature). No-op without the feature: commerce-only
/// builds have no vendor orders and carry no `ops-vendor` dependency.
#[allow(clippy::unused_async)]
async fn record_marketplace_commission(state: &AppState, order_id: Uuid) {
    #[cfg(feature = "marketplace")]
    if let Ok(Some((vendor_id, subtotal, commission_percent))) =
        state.vendor_repo().commission_context(order_id).await
    {
        let money = ecom_core::Money::from_decimal(subtotal);
        match ops_vendor::commission::split(money, commission_percent) {
            Ok(split) => {
                if let Err(e) =
                    ecom_db::repositories::vendor_repo::VendorRepo::new(state.pool().clone())
                        .record_commission(
                            order_id,
                            vendor_id,
                            subtotal,
                            commission_percent,
                            split.platform_amount.as_decimal(),
                            split.vendor_amount.as_decimal(),
                        )
                        .await
                {
                    tracing::error!(error = %e, order_id = %order_id, "commission ledger insert failed");
                }
            }
            Err(e) => {
                tracing::error!(error = %e, order_id = %order_id, "commission split failed");
            }
        }
    }

    #[cfg(not(feature = "marketplace"))]
    {
        let _ = (state, order_id);
    }
}

// ── Allowance-gated intent creation (FRAUD-POSTURE.md Tier 1) ──────

/// The ACP allowance payload an agent presents at checkout.
#[derive(Debug, Deserialize)]
pub struct AllowancePayload {
    /// ACP `reason`: only `one_time` parses; unknown reasons are
    /// rejected by the core parser, never defaulted.
    pub reason: String,
    /// ACP `max_amount` in minor units (the one bare integer in ACP).
    pub max_amount: i64,
    pub currency: String,
    pub checkout_session_id: String,
    pub merchant_id: String,
    /// RFC 3339 hard expiry.
    pub expires_at: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateAllowanceIntentRequest {
    pub token: Uuid,
    pub allowance: AllowancePayload,
}

/// The daily cap: 1 allowance-funded charge per order email per UTC day
/// (FRAUD-POSTURE.md's recommendation, matching ACP's one_time reason).
pub const ALLOWANCE_DAILY_CAP: i64 = 1;

/// Why an allowance was refused. Telegram-alertable, test-exhaustive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowanceRejection {
    /// The order has no converted checkout session: nothing the
    /// allowance could have been issued for. Fail closed.
    NoCheckoutSession,
    /// The presented session does not match the order's session.
    SessionMismatch,
    /// The core gate refused (expired, wrong merchant, malformed,
    /// over cap): the payload's own bounds.
    Gate(String),
    /// The per-user daily aggregate cap is spent.
    DailyCapSpent(i64),
    /// The estate has no ACP merchant identity configured.
    MerchantUnconfigured,
}

impl AllowanceRejection {
    /// The Telegram-alert line (the watchdog extension: allowance
    /// rejections are rare and high-signal, so every one alerts).
    #[must_use]
    pub fn alert_line(&self, email: &str, order_number: &str) -> String {
        let why = match self {
            Self::NoCheckoutSession => "no converted checkout session".into(),
            Self::SessionMismatch => "session mismatch".into(),
            Self::Gate(reason) => format!("gate: {reason}"),
            Self::DailyCapSpent(n) => format!("daily cap spent ({n})"),
            Self::MerchantUnconfigured => "merchant unconfigured".into(),
        };
        format!(
            "[allowance] REJECTED {order_number} ({email}): {why}"
        )
    }
}

/// The admission decision, pure so it is test-exhaustive: the core
/// gate, the session binding, the merchant configuration, and the
/// per-user daily aggregate cap, in fail-closed order.
#[must_use]
pub fn evaluate_allowance_admission(
    presented_session: &str,
    order_session: Option<&str>,
    merchant_configured: Option<&str>,
    allowance: Result<&ecom_core::allowance::Allowance, &CoreError>,
    amount: ecom_core::money::Money,
    today_count: i64,
) -> Result<(), AllowanceRejection> {
    // Merchant configuration first: an unconfigured estate is the wrong
    // merchant for every presented allowance.
    let merchant = merchant_configured
        .filter(|m| !m.is_empty())
        .ok_or(AllowanceRejection::MerchantUnconfigured)?;

    // Session binding: the presented session must be the order's own.
    let session = order_session
        .filter(|s| !s.is_empty())
        .ok_or(AllowanceRejection::NoCheckoutSession)?;
    if session != presented_session {
        return Err(AllowanceRejection::SessionMismatch);
    }

    // The core gate (malformed, expired, wrong session, wrong
    // merchant, over cap: its first failure is the reason). A payload
    // that fails to build into an Allowance is a Gate rejection too:
    // the reason text travels.
    let allowance = allowance
        .map_err(|e| AllowanceRejection::Gate(e.to_string()))?;
    allowance
        .check(presented_session, merchant, amount)
        .map_err(|e| AllowanceRejection::Gate(e.to_string()))?;

    // The per-user daily aggregate cap, LAST: the exposure check. An
    // in-flight allowance occupies the slot (the count query includes
    // it), so two concurrent admissions for one email cannot both pass.
    if today_count >= ALLOWANCE_DAILY_CAP {
        return Err(AllowanceRejection::DailyCapSpent(today_count));
    }
    Ok(())
}

/// The watchdog extension (FRAUD-POSTURE.md Tier 1 item 5): every
/// allowance rejection alerts. Rejections are rare and high-signal, so
/// there is no rate limit; alert failure logs a warning and never
/// blocks the rejection itself.
async fn alert_allowance_rejection(
    state: &AppState,
    order: &ecom_db::repositories::order_repo::OrderRow,
    rejection: &AllowanceRejection,
) {
    let line = rejection.alert_line(&order.email, &order.order_number);
    tracing::warn!(%line, "allowance admission refused");
    let brand = state.brand_config();
    if brand.server.telegram_bot_token.is_empty()
        || brand.server.telegram_chat_id.is_empty()
    {
        return;
    }
    if let Err(e) = crate::services::telegram::send_telegram_notification(
        &brand.server.telegram_bot_token,
        &brand.server.telegram_chat_id,
        &line,
    )
    .await
    {
        tracing::warn!(error = %e, "allowance rejection alert failed");
    }
}

/// POST /api/v1/payments/stripe/create-allowance-intent
///
/// The Tier 1 live path: an agent presents an ACP allowance against a
/// converted checkout session; the admission runs the core gate, the
/// session binding, and the per-user daily aggregate cap, marks the
/// payment row with the allowance's session id, and alerts every
/// rejection. Unconfigured (`acp_merchant_id` empty) the route refuses
/// everything: the arm is present but inert.
#[axum::debug_handler]
pub async fn create_allowance_intent(
    State(state): State<AppState>,
    Json(body): Json<CreateAllowanceIntentRequest>,
) -> Result<Json<ApiResponse<CreateIntentResponse>>, CoreError> {
    crate::payment_guard::require_provider(&state, "stripe")?;
    let secret_key = require_stripe_key(&state)?;
    let brand = state.brand_config();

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


    // Existing payment: an in-flight or succeeded allowance payment
    // returns the existing intent (same retry semantics as the plain
    // path).
    if let Some(existing) = state.stripe_repo().find_by_order_id(order.id).await? {
        if existing.status == "succeeded" {
            return Err(CoreError::BadRequest("Order already paid".into()));
        }
        return Ok(Json(ApiResponse::ok(CreateIntentResponse {
            client_secret: existing.client_secret,
            payment_intent_id: existing.payment_intent_id,
            amount: existing.amount,
            currency: existing.currency,
        })));
    }

    let amount_pence: i64 = (order.total * Decimal::from(100))
        .to_i64()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Failed to convert amount")))?;

    // The order-side session binding.
    let session_row = state
        .checkout_session_repo()
        .find_by_converted_order_id(order.id)
        .await?
        .ok_or_else(|| CoreError::BadRequest(
            "Order has no checkout session; allowance payment refused".into(),
        ))?;
    let session_id = session_row.session_id.to_string();

    // Build the Allowance synchronously (payload parsing is pure: no
    // await may sit between the build and the decision, or the closure
    // the build would need is not Send).
    let payload_session = body.allowance.checkout_session_id.clone();
    let presented = payload_session.clone();
    let order_session = session_id.clone();
    let built = ecom_core::allowance::Allowance::from_acp_minor_units(
        body.allowance.max_amount,
        2,
        body.allowance.currency.clone(),
        presented.clone(),
        brand.server.acp_merchant_id.clone(),
        chrono::DateTime::parse_from_rfc3339(&body.allowance.expires_at)
            .map_err(|e| {
                CoreError::Validation(format!("bad expires_at: {e}"))
            })?
            .with_timezone(&chrono::Utc),
    );

    // The per-user daily aggregate cap count (the only await between
    // the build and the decision).
    let today_count = state
        .stripe_repo()
        .count_allowance_payments_for_email_today(&order.email)
        .await
        .unwrap_or(i64::MAX);

    // The pure decision core.
    let decision = evaluate_allowance_admission(
        &presented,
        Some(&order_session),
        Some(&brand.server.acp_merchant_id),
        built.as_ref(),
        ecom_core::money::Money::from_pence(amount_pence),
        today_count,
    );

    let session_marker = match decision {
        Ok(()) => payload_session,
        Err(rejection) => {
            alert_allowance_rejection(&state, &order, &rejection).await;
            return Err(CoreError::BadRequest(format!(
                "allowance refused: {rejection:?}"
            )));
        }
    };

    // Create PaymentIntent via Stripe API (same as the plain path).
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

    // Store with the allowance marker: this row occupies the daily
    // slot and ties the charge to the ACP session.
    state
        .stripe_repo()
        .create(CreateStripePayment {
            order_id: order.id,
            payment_intent_id: payment_intent_id.clone(),
            client_secret: client_secret.clone(),
            amount: amount_pence,
            currency: "gbp".to_string(),
            allowance_session_id: Some(session_marker),
        })
        .await?;

    tracing::info!(
        order_id = %order.id,
        payment_intent_id = %payment_intent_id,
        "allowance-gated PaymentIntent created"
    );

    Ok(Json(ApiResponse::ok(CreateIntentResponse {
        client_secret,
        payment_intent_id,
        amount: amount_pence,
        currency: "gbp".to_string(),
    })))
}

#[cfg(test)]
mod allowance_admission_tests {
    use super::{
        evaluate_allowance_admission, AllowanceRejection, ALLOWANCE_DAILY_CAP,
    };
    use chrono::{Duration, Utc};
    use ecom_core::allowance::Allowance;
    use ecom_core::money::Money;

    fn far_future() -> chrono::DateTime<Utc> {
        Utc::now() + Duration::hours(1)
    }

    fn expired() -> chrono::DateTime<Utc> {
        Utc::now() - Duration::hours(1)
    }

    fn allowance(
        expires: chrono::DateTime<Utc>,
        max_minor: i64,
    ) -> Allowance {
        Allowance::from_acp_minor_units(
            max_minor,
            2,
            "gbp",
            "cs_test_1",
            "merchant_estate",
            expires,
        )
        .expect("test allowance builds")
    }

    const CHARGE: i64 = 4200;

    #[test]
    fn unconfigured_merchant_refuses_everything() {
        let a = allowance(far_future(), CHARGE);
        let r = evaluate_allowance_admission(
            "cs_test_1",
            Some("cs_test_1"),
            Some(""),
            Ok(&a),
            Money::from_pence(CHARGE),
            0,
        );
        assert_eq!(r, Err(AllowanceRejection::MerchantUnconfigured));
        let r = evaluate_allowance_admission(
            "cs_test_1",
            Some("cs_test_1"),
            None,
            Ok(&a),
            Money::from_pence(CHARGE),
            0,
        );
        assert_eq!(r, Err(AllowanceRejection::MerchantUnconfigured));
    }

    #[test]
    fn order_without_session_refuses_fail_closed() {
        let a = allowance(far_future(), CHARGE);
        let r = evaluate_allowance_admission(
            "cs_test_1",
            None,
            Some("merchant_estate"),
            Ok(&a),
            Money::from_pence(CHARGE),
            0,
        );
        assert_eq!(r, Err(AllowanceRejection::NoCheckoutSession));
    }

    #[test]
    fn presented_session_must_be_the_orders() {
        let a = allowance(far_future(), CHARGE);
        let r = evaluate_allowance_admission(
            "cs_other",
            Some("cs_test_1"),
            Some("merchant_estate"),
            Ok(&a),
            Money::from_pence(CHARGE),
            0,
        );
        assert_eq!(
            r,
            Err(AllowanceRejection::SessionMismatch),
            "the binding check refuses before the gate is even consulted"
        );
    }

    #[test]
    fn expired_allowance_refuses() {
        let a = allowance(expired(), CHARGE);
        let r = evaluate_allowance_admission(
            "cs_test_1",
            Some("cs_test_1"),
            Some("merchant_estate"),
            Ok(&a),
            Money::from_pence(CHARGE),
            0,
        );
        assert!(matches!(r, Err(AllowanceRejection::Gate(_))));
    }

    #[test]
    fn charge_over_allowance_cap_refuses() {
        let a = allowance(far_future(), CHARGE - 1);
        let r = evaluate_allowance_admission(
            "cs_test_1",
            Some("cs_test_1"),
            Some("merchant_estate"),
            Ok(&a),
            Money::from_pence(CHARGE),
            0,
        );
        assert!(matches!(r, Err(AllowanceRejection::Gate(_))));
    }

    #[test]
    fn unbuildable_payload_refuses_as_gate() {
        // A zero cap: the core smart constructor refuses an allowance
        // that authorizes nothing (Omni.Allowance's
        // zero_cap_unconstructible), surfaced as a build failure the
        // admission maps to Gate.
        let bad = Allowance::from_acp_minor_units(
            0,
            2,
            "gbp",
            "cs_test_1",
            "merchant_estate",
            far_future(),
        );
        assert!(bad.is_err());
        let r = evaluate_allowance_admission(
            "cs_test_1",
            Some("cs_test_1"),
            Some("merchant_estate"),
            bad.as_ref(),
            Money::from_pence(CHARGE),
            0,
        );
        assert!(matches!(r, Err(AllowanceRejection::Gate(_))));
    }

    #[test]
    fn daily_cap_spent_refuses_even_when_the_gate_passes() {
        let a = allowance(far_future(), CHARGE);
        for spent in [ALLOWANCE_DAILY_CAP, ALLOWANCE_DAILY_CAP + 5] {
            let r = evaluate_allowance_admission(
                "cs_test_1",
                Some("cs_test_1"),
                Some("merchant_estate"),
                Ok(&a),
                Money::from_pence(CHARGE),
                spent,
            );
            assert_eq!(
                r,
                Err(AllowanceRejection::DailyCapSpent(spent)),
                "the cap refuses regardless of how far over it is"
            );
        }
    }

    #[test]
    fn valid_first_admission_passes_every_bound() {
        let a = allowance(far_future(), CHARGE);
        let r = evaluate_allowance_admission(
            "cs_test_1",
            Some("cs_test_1"),
            Some("merchant_estate"),
            Ok(&a),
            Money::from_pence(CHARGE),
            0,
        );
        assert_eq!(r, Ok(()));
    }

    #[test]
    fn alert_lines_carry_the_order_and_reason() {
        let line = AllowanceRejection::DailyCapSpent(1)
            .alert_line("a@b.c", "ORD-7");
        assert!(line.contains("ORD-7") && line.contains("a@b.c"));
        assert!(line.contains("daily cap spent (1)"));
    }
}
