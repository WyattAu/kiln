//! The allowance-gated checkout pipeline: one admission, two front
//! doors (the HTTP route and the MCP port adapter both delegate here).
//!
//! Extracted from the route handler (cycle 11 iteration 2) so the MCP
//! `checkout_with_allowance` tool and the REST surface cannot drift:
//! whichever door an agent uses, the decision order, the cap, the
//! marker, and the watchdog alert are this one function.

use ecom_core::CoreError;
use ecom_core::allowance::Allowance;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use uuid::Uuid;

use crate::routes::stripe::{CreateIntentResponse, evaluate_allowance_admission};
use crate::state::AppState;

/// The ACP allowance payload an agent or HTTP client presents.
///
/// Shaped for the wire (strings, minor units) and converted into the
/// core [`Allowance`] value inside [`admit_allowance`].
#[derive(Debug, Clone)]
pub struct AllowanceCheckoutPayload {
    pub reason: String,
    pub max_amount: i64,
    pub currency: String,
    pub checkout_session_id: String,
    pub merchant_id: String,
    pub expires_at: String,
}

/// Run the full admission pipeline for one allowance-gated checkout:
/// guards, order lookup, session binding, the pure decision core, the
/// cap, the Stripe call, and the marked payment row.
///
/// # Errors
///
/// [`CoreError::BadRequest`] on any admission refusal (the message is
/// the rejection reason), `NotFound` for an unknown token, and
/// `Internal` for Stripe or storage failures.
pub async fn admit_allowance(
    state: &AppState,
    order_token: Uuid,
    payload: &AllowanceCheckoutPayload,
) -> Result<CreateIntentResponse, CoreError> {
    crate::payment_guard::require_provider(state, "stripe")?;
    let secret_key = crate::routes::stripe::require_stripe_key(state)?;
    let brand = state.brand_config();

    let order = state
        .order_repo()
        .find_by_token(order_token)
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
        return Ok(CreateIntentResponse {
            client_secret: existing.client_secret,
            payment_intent_id: existing.payment_intent_id,
            amount: existing.amount,
            currency: existing.currency,
        });
    }

    let amount_pence: i64 = (order.total * Decimal::from(100))
        .to_i64()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Failed to convert amount")))?;

    // The order-side session binding.
    let session_row = state
        .checkout_session_repo()
        .find_by_converted_order_id(order.id)
        .await?
        .ok_or_else(|| {
            CoreError::BadRequest("Order has no checkout session; allowance payment refused".into())
        })?;
    let session_id = session_row.session_id.to_string();

    let built = build_allowance(state, &order, payload).await?;

    // The per-user daily aggregate cap count (the only await between
    // the build and the decision). A count failure is treated as the
    // cap being spent: fail closed.
    let today_count = state
        .stripe_repo()
        .count_allowance_payments_for_email_today(&order.email)
        .await
        .unwrap_or(i64::MAX);

    // The pure decision core.
    let decision = evaluate_allowance_admission(
        &payload.checkout_session_id,
        Some(&session_id),
        Some(&brand.server.acp_merchant_id),
        Ok(&built),
        ecom_core::money::Money::from_pence(amount_pence),
        today_count,
    );

    let session_marker = match decision {
        Ok(()) => payload.checkout_session_id.clone(),
        Err(rejection) => {
            crate::routes::stripe::alert_allowance_rejection(state, &order, &rejection).await;
            return Err(CoreError::BadRequest(format!(
                "allowance refused: {rejection:?}"
            )));
        }
    };

    let (payment_intent_id, client_secret) =
        create_stripe_intent(&order, amount_pence, &secret_key).await?;

    // Store with the allowance marker: this row occupies the daily
    // slot and ties the charge to the ACP session. The day-key unique
    // index (migration 1790000247) is the enforcement: a 23505 here is
    // a concurrent admission winning the slot between the pre-check
    // and this insert. The refusal still alerts; the orphan
    // PaymentIntent is uncaptured and expires at Stripe.
    if let Err(e) = state
        .stripe_repo()
        .create(ecom_db::repositories::stripe_repo::CreateStripePayment {
            order_id: order.id,
            payment_intent_id: payment_intent_id.clone(),
            client_secret: client_secret.clone(),
            amount: amount_pence,
            currency: "gbp".to_string(),
            allowance_session_id: Some(session_marker),
        })
        .await
    {
        let is_slot_conflict = e
            .as_database_error()
            .is_some_and(|d| d.code().as_deref() == Some("23505"));
        if is_slot_conflict {
            let rejection =
                crate::routes::stripe::AllowanceRejection::DailyCapSpent(today_count + 1);
            crate::routes::stripe::alert_allowance_rejection(state, &order, &rejection).await;
            return Err(CoreError::BadRequest(
                "allowance refused: the daily allowance limit was just spent".into(),
            ));
        }
        return Err(e.into());
    }

    tracing::info!(
        order_id = %order.id,
        payment_intent_id = %payment_intent_id,
        "allowance-gated PaymentIntent created"
    );

    Ok(CreateIntentResponse {
        client_secret,
        payment_intent_id,
        amount: amount_pence,
        currency: "gbp".to_string(),
    })
}

/// Create the Stripe `PaymentIntent` for one order (the call both front
/// doors share).
///
/// # Errors
///
/// [`CoreError::Internal`] on any Stripe API failure.
async fn create_stripe_intent(
    order: &ecom_db::repositories::order_repo::OrderRow,
    amount_pence: i64,
    secret_key: &str,
) -> Result<(String, String), CoreError> {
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
        .post(crate::routes::stripe::STRIPE_API_BASE)
        .bearer_auth(secret_key)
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
    Ok((payment_intent_id, client_secret))
}
/// Validate the presented reason and build the core [`Allowance`] from
/// the payload.
///
/// The reason must parse (unknown reasons are refused, never coerced
/// to `one_time`), and the allowance carries the PRESENTED merchant:
/// the gate's wrong-merchant refusal needs the presented value to
/// compare against the configured one. Building from config here would
/// make that check vacuous.
///
/// # Errors
///
/// [`CoreError::BadRequest`] on an unknown reason or a bad expiry,
/// after alerting.
async fn build_allowance(
    state: &AppState,
    order: &ecom_db::repositories::order_repo::OrderRow,
    payload: &AllowanceCheckoutPayload,
) -> Result<Allowance, CoreError> {
    // The presented reason must parse: an unknown reason is refused,
    // never silently coerced to one_time (the core type's own rule).
    if ecom_core::allowance::AllowanceReason::parse(&payload.reason).is_err() {
        let rejection =
            crate::routes::stripe::AllowanceRejection::Gate("unknown allowance reason".into());
        crate::routes::stripe::alert_allowance_rejection(state, order, &rejection).await;
        return Err(CoreError::BadRequest(
            "allowance refused: unknown reason".into(),
        ));
    }

    // Build with the PRESENTED merchant: the gate's wrong-merchant
    // refusal needs the presented value to compare against the
    // configured one. Building from config here would make the check
    // vacuous.
    Allowance::from_acp_minor_units(
        payload.max_amount,
        2,
        payload.currency.clone(),
        payload.checkout_session_id.clone(),
        payload.merchant_id.clone(),
        chrono::DateTime::parse_from_rfc3339(&payload.expires_at)
            .map_err(|e| CoreError::Validation(format!("bad expires_at: {e}")))?
            .with_timezone(&chrono::Utc),
    )
}
