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

    // Trade-services stage orders (deposit/balance carriers) never get
    // their own invoice — they exist for payment-rail plumbing, and the
    // job's real invoice renders from InvoiceData at the invoice
    // hand-off. Suppressed BEFORE the lease claim so no invoice number
    // is burned on an order that will never show one.
    if order_stage_order_marker(&repo, order_id).await? {
        tracing::debug!(order_id = %order_id, "stage order — invoice suppressed");
        return Ok(());
    }

    // Atomic lease claim: the invoice-number check alone is racy when two
    // payment confirmations arrive concurrently.
    if !repo
        .claim_invoice_delivery(order_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
    {
        tracing::debug!(order_id = %order_id, "Order invoice already claimed or sent — skipping");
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

    let invoice_number = OrderRepo::invoice_number_for_order_number(&order.order_number);

    let invoice_data = sender.build_from_order(&invoice_number, &order, &items);
    let pdf_bytes = sender
        .generate_pdf(&invoice_data)
        .map_err(CoreError::Internal)?;

    let token_str = order.secure_token.to_string();
    if let Err(error) = sender
        .send_invoice_email(&invoice_data, &pdf_bytes, &token_str, &order.locale)
        .await
    {
        let _ = repo.clear_invoice_delivery_claim(order_id).await;
        return Err(CoreError::Internal(error));
    }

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

/// Whether this order is a trade-services stage order (a deposit or
/// balance carrier for an `ops-service` job). Marked via the order's
/// `notes` field at creation — see
/// `ops_service::schema::create_job_stage_order`.
async fn order_stage_order_marker(
    repo: &OrderRepo,
    order_id: uuid::Uuid,
) -> Result<bool, CoreError> {
    let order = repo
        .find_by_id(order_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(order
        .and_then(|o| o.notes)
        .is_some_and(|notes| notes.starts_with("trade-services ")))
}
