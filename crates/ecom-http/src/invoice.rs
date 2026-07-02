//! Invoice delivery helper shared by the order-creation and payment-completion
//! flows.
//!
//! [`send_invoice_for_order`] is intentionally idempotent: it only sends when
//! the order has not already been invoiced (`invoice_sent_at IS NULL`). Both the
//! crypto payment poller and the `GoCardless` webhook delegate here so the brand
//! invoice is delivered exactly once per order.

use ecom_core::CoreError;
use ecom_db::repositories::order_repo::OrderRepo;
use tracing;

use crate::state::AppState;

/// Generate, email, and record an invoice for an order.
///
/// Skips silently (returns `Ok`) when:
/// - no `InvoiceSender` is configured (feature disabled), or
/// - the order was already invoiced.
///
/// All other failures are logged and returned as a [`CoreError::Internal`] so
/// callers can decide whether to surface them (most callers fire-and-forget).
///
/// # Errors
///
/// Returns an error if invoice allocation, PDF generation, or email sending
/// fails for an order that should have been invoiced.
pub async fn send_invoice_for_order(
    state: &AppState,
    order_id: uuid::Uuid,
) -> Result<(), CoreError> {
    let Some(sender) = state.invoice_sender() else {
        tracing::debug!(
            order_id = %order_id,
            "Invoice sender not configured — skipping invoice"
        );
        return Ok(());
    };

    let repo = OrderRepo::new(state.pool().clone());

    // Idempotency guard: never invoice the same order twice.
    if repo
        .invoice_number_for(order_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .is_some()
    {
        tracing::debug!(order_id = %order_id, "Order already invoiced — skipping");
        return Ok(());
    }

    let order = repo
        .find_by_id(order_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound(format!("Order {order_id} not found")))?;
    let items = repo
        .get_items(order_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    let invoice_number = repo
        .next_invoice_number()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    let invoice_data = sender.build_from_order(&invoice_number, &order, &items);
    let pdf_bytes = sender
        .generate_pdf(&invoice_data)
        .map_err(CoreError::Internal)?;

    let token_str = order.secure_token.to_string();
    sender
        .send_invoice_email(
            &invoice_data,
            &pdf_bytes,
            &token_str,
            &state.config().public_base_url,
        )
        .await
        .map_err(CoreError::Internal)?;

    // Persist the allocated invoice number + sent timestamp.
    if let Err(e) = repo.mark_invoice_sent(order_id, &invoice_number).await {
        tracing::warn!(
            error = %e,
            order_id = %order_id,
            invoice_number = %invoice_number,
            "Invoice email sent but failed to persist invoice_number"
        );
    }

    tracing::info!(
        order_id = %order_id,
        invoice_number = %invoice_number,
        "Invoice generated and delivered"
    );
    Ok(())
}
