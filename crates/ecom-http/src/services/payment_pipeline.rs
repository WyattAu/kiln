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
#[allow(clippy::too_many_lines)]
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
        // Fetch order items for the email breakdown.
        let items: Vec<ecom_email::templates::OrderItemData> =
            match state.order_repo().get_items(order_id).await {
                Ok(rows) => rows
                    .into_iter()
                    .map(|i| {
                        let line_total = i.price * rust_decimal::Decimal::from(i.quantity);
                        ecom_email::templates::OrderItemData {
                            product_name: i.product_name,
                            variant_name: i.variant_name,
                            price: format!("{0:.2}", i.price),
                            quantity: i.quantity,
                            line_total: format!("{line_total:.2}"),
                        }
                    })
                    .collect(),
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        order_id = %order_id,
                        "confirm_payment: failed to fetch order items for email"
                    );
                    vec![]
                }
            };

        let subtotal = order.subtotal;
        let shipping = order.shipping_cost;
        let total = order.total;
        // Compute promo discount: if subtotal + shipping > total, there was a discount.
        let promo_discount = (subtotal + shipping - total).max(rust_decimal::Decimal::ZERO);
        let subtotal_after_promo = subtotal - promo_discount;

        let order_date_display = order.created_at.format("%d %b %Y").to_string();
        let shipping_address_display =
            ecom_email::templates::format_shipping_address(order.shipping_address.as_ref());
        let payment_method_key = ecom_email::templates::payment_method_key(&order.payment_method);

        let data = ecom_email::templates::PaymentReceivedData {
            first_name: order.first_name.clone(),
            order_number: order.order_number.clone(),
            order_date: order_date_display,
            coin: provider.to_string(),
            amount: format!("{total:.2}"),
            subtotal: format!("{subtotal:.2}"),
            promo_code: String::new(), // Populated when promo info is available on the order
            promo_discount: format!("{promo_discount:.2}"),
            subtotal_after_promo: format!("{subtotal_after_promo:.2}"),
            shipping: format!("{shipping:.2}"),
            gbp_total: format!("{total:.2}"),
            currency: "GBP".to_string(),
            confirmations: 1,
            order_token: order.secure_token.to_string(),
            items,
            shipping_address: shipping_address_display,
            payment_method_key,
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

    // ── Send Telegram notification ─────────────────────────────────
    let config = state.config();
    if let (Some(bot_token), Some(chat_id)) = (&config.telegram_bot_token, &config.telegram_chat_id) {
        if !bot_token.is_empty() && !chat_id.is_empty() {
            let items: Vec<(String, i32)> = items
                .iter()
                .map(|i| (i.product_name.clone(), i.quantity))
                .collect();
            if let Err(e) = crate::services::telegram::notify_new_order(
                bot_token,
                chat_id,
                &order.order_number,
                &order.email,
                &items,
                &format!("{:.2}", order.total),
                provider,
            )
            .await
            {
                tracing::warn!(error = %e, order_id = %order_id, "confirm_payment: failed to send Telegram notification");
            }
        }
    }

    // Record metrics
    let total_f64: f64 = order.total.try_into().unwrap_or(0.0);
    crate::metrics_registry::record_order_created(provider, total_f64);

    Ok(true)
}
