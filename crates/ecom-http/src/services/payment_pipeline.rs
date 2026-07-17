//! Unified payment confirmation pipeline.
//!
//! Every payment provider (crypto poller, Fena verify, `GoCardless` webhook,
//! Stripe webhook, Wallid webhook) delegates here instead of implementing
//! their own confirmation logic with separate DB calls.
//!
//! This function is **idempotent**: if the order is already `paid`, it
//! returns `Ok` without re-sending emails or invoices.

use uuid::Uuid;

use ecom_core::CoreError;

use crate::state::AppState;

/// Confirm a payment: mark the order as paid, send the payment-received
/// email, and deliver the branded invoice.
///
/// All providers MUST call this instead of manually marking orders paid.
/// The function is idempotent — safe to call multiple times.
///
/// # Errors
///
/// Returns an error only if the DB update fails catastrophically. Email
/// and invoice failures are logged as warnings, not propagated.
pub async fn confirm_payment(
    state: &AppState,
    order_id: Uuid,
    provider: &str,
) -> Result<bool, CoreError> {
    let repo = state.order_repo();

    // ── Idempotency: skip if already paid ──────────────────────────
    let Some(order) = repo.find_by_id(order_id).await? else {
        tracing::warn!(order_id = %order_id, provider, "confirm_payment: order not found");
        return Ok(false);
    };

    if order.status == "paid" {
        tracing::debug!(order_id = %order_id, "confirm_payment: already paid — idempotent skip");
        return Ok(false);
    }

    // ── Mark order as paid ─────────────────────────────────────────
    repo.update_status(order_id, "paid").await.map_err(|e| {
        tracing::error!(error = ?e, order_id = %order_id, "confirm_payment: failed to mark paid");
        CoreError::Internal(e.into())
    })?;

    tracing::info!(
        order_id = %order_id,
        provider,
        order_number = %order.order_number,
        "Payment confirmed — order marked as paid"
    );

    // ── Send payment received email ────────────────────────────────
    if let Some(sender) = state.email_sender() {
        let data = ecom_email::templates::PaymentReceivedData {
            first_name: order.first_name.clone(),
            order_number: order.order_number.clone(),
            coin: provider.to_string(),
            amount: format!("{}", order.total),
            gbp_total: format!("{}", order.total),
            shipping: format!("{}", order.shipping_cost),
            confirmations: 1,
            order_token: order.secure_token.to_string(),
        };

        match state.render_email(
            ecom_email::templates::template_names::PAYMENT_RECEIVED,
            &data,
        ) {
            Some(Ok(html)) => {
                if let Err(e) = sender
                    .send(
                        &order.email,
                        &format!("Payment Received - {}", order.order_number),
                        &html,
                    )
                    .await
                {
                    tracing::warn!(error = %e, "confirm_payment: failed to send payment received email");
                }
            }
            Some(Err(e)) => {
                tracing::warn!(error = %e, "confirm_payment: failed to render payment received template");
            }
            None => {
                tracing::warn!("confirm_payment: email globals not configured");
            }
        }
    }

    // ── Send branded invoice ───────────────────────────────────────
    if let Err(e) = crate::invoice::send_invoice_for_order(state, order_id).await {
        tracing::warn!(error = %e, order_id = %order_id, "confirm_payment: failed to send invoice");
    }

    // Record metrics
    let total_f64: f64 = order.total.try_into().unwrap_or(0.0);
    crate::metrics_registry::record_order_created(provider, total_f64);

    Ok(true)
}
