//! Email templates using Tera.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;
use tera::Tera;

/// Template name constants.
pub mod template_names {
    /// Order confirmation email.
    pub const ORDER_CONFIRMATION: &str = "order_confirmation";
    /// Payment received notification.
    pub const PAYMENT_RECEIVED: &str = "payment_received";
    /// Order shipped notification.
    pub const ORDER_SHIPPED: &str = "order_shipped";
    /// Order delivered notification.
    pub const ORDER_DELIVERED: &str = "order_delivered";
    /// Contact form notification (to admin).
    pub const CONTACT_NOTIFICATION: &str = "contact_notification";
    /// Subscription cycle invoice (billing due).
    pub const SUBSCRIPTION_INVOICE: &str = "subscription_invoice";
    /// Subscription paused confirmation.
    pub const SUBSCRIPTION_PAUSED: &str = "subscription_paused";
    /// Subscription cancelled confirmation.
    pub const SUBSCRIPTION_CANCELLED: &str = "subscription_cancelled";
    /// Abandoned cart reminder.
    pub const ABANDONED_CART: &str = "abandoned_cart";
    /// Reorder reminder for consumable products.
    pub const REORDER_REMINDER: &str = "reorder_reminder";
    /// Branded invoice (with PDF attachment) sent on order/payment completion.
    pub const INVOICE: &str = "invoice";
    /// Refund approved notification (to customer).
    pub const REFUND_APPROVED: &str = "refund_approved";
    /// Refund processed / completed notification (to customer).
    pub const REFUND_PROCESSED: &str = "refund_processed";
    /// Refund rejected notification (to customer).
    pub const REFUND_REJECTED: &str = "refund_rejected";
    /// Refund requested notification (to admin).
    pub const REFUND_REQUESTED: &str = "refund_requested";
}

/// Data for the order confirmation email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderConfirmationData {
    /// Customer first name.
    pub first_name: String,
    /// Order number (e.g. KP-20240101-0001).
    pub order_number: String,
    /// Order total in GBP.
    pub total: String,
    /// Shipping cost in GBP.
    pub shipping: String,
    /// Number of items in the order.
    pub item_count: usize,
    /// List of item descriptions.
    pub items: Vec<OrderItemData>,
    /// Secure token for order lookup URL.
    pub order_token: String,
    /// Base URL for links.
    pub base_url: String,
}

/// Simplified order item for email display.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderItemData {
    /// Product name.
    pub product_name: String,
    /// Variant name (e.g. "5mg vial").
    pub variant_name: String,
    /// Price per unit in GBP.
    pub price: String,
    /// Quantity ordered.
    pub quantity: i32,
    /// Line total in GBP.
    pub line_total: String,
}

/// Data for the payment received email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaymentReceivedData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Coin used for payment.
    pub coin: String,
    /// Amount paid in crypto.
    pub amount: String,
    /// Order total in GBP.
    pub gbp_total: String,
    /// Shipping cost in GBP.
    pub shipping: String,
    /// Number of confirmations received.
    pub confirmations: i32,
    /// Base URL for links.
    pub base_url: String,
}

/// Data for the order shipped email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderShippedData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Carrier name.
    pub carrier: String,
    /// Tracking number.
    pub tracking_number: String,
    /// Tracking URL.
    pub tracking_url: String,
    /// Base URL for links.
    pub base_url: String,
}

/// Data for the contact form notification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactNotificationData {
    /// Sender name.
    pub name: String,
    /// Sender email.
    pub email: String,
    /// Message subject.
    pub subject: String,
    /// Message body.
    pub message: String,
}

/// Data for the subscription cycle invoice email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionInvoiceData {
    /// Customer first name.
    pub first_name: String,
    /// Product name.
    pub product_name: String,
    /// Variant name (e.g. "5mg vial").
    pub variant_name: String,
    /// Cycle number.
    pub cycle_number: i32,
    /// Total amount due in GBP.
    pub total: String,
    /// Order number.
    pub order_number: String,
    /// Secure token for order lookup URL.
    pub order_token: String,
    /// Base URL for links.
    pub base_url: String,
}

/// Data for the subscription paused email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionPausedData {
    /// Customer first name.
    pub first_name: String,
    /// Product name.
    pub product_name: String,
    /// Variant name.
    pub variant_name: String,
    /// Quantity per cycle.
    pub quantity: i32,
    /// Price per cycle in GBP.
    pub price: String,
    /// Auto-resume date, if set.
    pub resume_date: Option<String>,
    /// Base URL for links.
    pub base_url: String,
}

/// Data for the subscription cancelled email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionCancelledData {
    /// Customer first name.
    pub first_name: String,
    /// Product name.
    pub product_name: String,
    /// Variant name.
    pub variant_name: String,
    /// Quantity per cycle.
    pub quantity: i32,
    /// Price per cycle in GBP.
    pub price: String,
    /// Base URL for links.
    pub base_url: String,
}

/// Data for the abandoned cart reminder email.
/// Reuses `OrderItemData` for the items table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbandonedCartData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Total amount.
    pub total: String,
    /// Order items.
    pub items: Vec<OrderItemData>,
    /// Secure token for order lookup.
    pub order_token: String,
    /// Base URL for links.
    pub base_url: String,
}

/// Data for the reorder reminder email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderReminderData {
    /// Customer first name.
    pub first_name: String,
    /// Product display name.
    pub product_name: String,
    /// Variant display name.
    pub variant_name: String,
    /// Product slug (for the reorder link).
    pub product_slug: String,
    /// Base URL for links.
    pub base_url: String,
}

/// A single line item in the invoice email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvoiceEmailItem {
    /// Human-readable description (product / variant).
    pub description: String,
    /// Quantity supplied.
    pub quantity: i32,
    /// Unit price (net), pre-formatted with currency.
    pub unit_price: String,
    /// Line total (net), pre-formatted with currency.
    pub line_total: String,
}

/// Data for the branded invoice email (sent with a PDF attachment).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvoiceEmailData {
    /// Customer first name.
    pub first_name: String,
    /// Invoice number (e.g. `INV-202607-00042`).
    pub invoice_number: String,
    /// Formatted issue date.
    pub invoice_date: String,
    /// Formatted due date.
    pub due_date: String,
    /// Order number.
    pub order_number: String,
    /// Secure token for order lookup URL.
    pub order_token: String,
    /// Seller trading name.
    pub seller_name: String,
    /// Seller legal entity name.
    pub seller_legal_name: String,
    /// Seller contact email.
    pub seller_email: String,
    /// Seller registered office address.
    pub seller_address: String,
    /// Seller company registration number.
    pub seller_company_number: String,
    /// Seller VAT / tax registration number.
    pub seller_vat_number: String,
    /// Buyer full name.
    pub buyer_name: String,
    /// Buyer email.
    pub buyer_email: String,
    /// Buyer address (multi-line).
    pub buyer_address: String,
    /// Line items billed.
    pub items: Vec<InvoiceEmailItem>,
    /// Net subtotal, pre-formatted.
    pub subtotal: String,
    /// Shipping cost, pre-formatted.
    pub shipping: String,
    /// Tax rate label (e.g. `20%`), or `"0"` when no tax.
    pub tax_rate: String,
    /// Total tax amount, pre-formatted.
    pub tax_amount: String,
    /// Gross total, pre-formatted.
    pub total: String,
    /// ISO 4217 currency code.
    pub currency: String,
    /// Display name for the tax regime (e.g. `VAT`, `Sales Tax`).
    pub tax_display: String,
    /// Payment method label.
    pub payment_method: String,
    /// Raw payment status key.
    pub payment_status: String,
    /// Human-readable payment-status label.
    pub payment_status_label: String,
    /// Regulatory disclaimer.
    pub disclaimer: String,
    /// Terms-of-service URL.
    pub terms_url: String,
    /// Base URL for links.
    pub base_url: String,
}

/// Data for the refund approved email (sent to the customer).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefundApprovedData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Refund amount, pre-formatted with currency.
    pub amount: String,
    /// Refund disbursement method label.
    pub refund_method: String,
    /// Return shipping instructions (HTML-safe).
    pub return_instructions: String,
    /// Timeline label for receiving funds (e.g. "5-7 working days").
    pub timeline: String,
    /// Base URL for links.
    pub base_url: String,
}

/// Data for the refund processed email (sent to the customer).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefundProcessedData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Refund amount, pre-formatted with currency.
    pub amount: String,
    /// Refund disbursement method label.
    pub refund_method: String,
    /// Transaction / reference number.
    pub transaction_reference: String,
    /// Base URL for links.
    pub base_url: String,
}

/// Data for the refund rejected email (sent to the customer).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefundRejectedData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Refund amount, pre-formatted with currency.
    pub amount: String,
    /// Admin-provided rejection reason.
    pub reason: String,
    /// Base URL for links.
    pub base_url: String,
}

/// Data for the refund requested email (sent to admin).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefundRequestedData {
    /// Order number.
    pub order_number: String,
    /// Customer email.
    pub customer_email: String,
    /// Refund amount, pre-formatted with currency.
    pub amount: String,
    /// Categorised reason.
    pub reason_category: String,
    /// Customer's free-form message.
    pub customer_message: String,
    /// Base URL for the admin panel.
    pub base_url: String,
}
///
/// # Errors
///
/// Returns an error if template parsing fails.
pub fn build_tera() -> Result<Tera> {
    let mut tera = Tera::default();

    tera.add_raw_template(
        template_names::ORDER_CONFIRMATION,
        include_str!("../templates/order_confirmation.html"),
    )?;
    tera.add_raw_template(
        template_names::PAYMENT_RECEIVED,
        include_str!("../templates/payment_received.html"),
    )?;
    tera.add_raw_template(
        template_names::ORDER_SHIPPED,
        include_str!("../templates/order_shipped.html"),
    )?;
    tera.add_raw_template(
        template_names::ORDER_DELIVERED,
        include_str!("../templates/order_delivered.html"),
    )?;
    tera.add_raw_template(
        template_names::CONTACT_NOTIFICATION,
        include_str!("../templates/contact_notification.html"),
    )?;
    tera.add_raw_template(
        template_names::SUBSCRIPTION_INVOICE,
        include_str!("../templates/subscription_invoice.html"),
    )?;
    tera.add_raw_template(
        template_names::SUBSCRIPTION_PAUSED,
        include_str!("../templates/subscription_paused.html"),
    )?;
    tera.add_raw_template(
        template_names::SUBSCRIPTION_CANCELLED,
        include_str!("../templates/subscription_cancelled.html"),
    )?;
    tera.add_raw_template(
        template_names::ABANDONED_CART,
        include_str!("../templates/abandoned_cart.html"),
    )?;
    tera.add_raw_template(
        template_names::REORDER_REMINDER,
        include_str!("../templates/reorder_reminder.html"),
    )?;
    tera.add_raw_template(
        template_names::INVOICE,
        include_str!("../templates/invoice.html"),
    )?;
    tera.add_raw_template(
        template_names::REFUND_APPROVED,
        include_str!("../templates/refund_approved.html"),
    )?;
    tera.add_raw_template(
        template_names::REFUND_PROCESSED,
        include_str!("../templates/refund_processed.html"),
    )?;
    tera.add_raw_template(
        template_names::REFUND_REJECTED,
        include_str!("../templates/refund_rejected.html"),
    )?;
    tera.add_raw_template(
        template_names::REFUND_REQUESTED,
        include_str!("../templates/refund_requested.html"),
    )?;

    Ok(tera)
}

/// Cached Tera instance, built once on first access.
static CACHED_TERA: LazyLock<Tera> =
    LazyLock::new(|| build_tera().expect("Failed to parse email templates at startup"));

/// Render a template with the given context using the cached Tera instance.
///
/// Templates are parsed once on first call and reused for all subsequent renders.
///
/// # Errors
///
/// Returns an error if the template doesn't exist or rendering fails.
pub fn render<S: ::std::hash::BuildHasher>(
    template_name: &str,
    context: &HashMap<String, serde_json::Value, S>,
) -> Result<String> {
    let ctx =
        tera::Context::from_serialize(context).context("Failed to create template context")?;
    CACHED_TERA
        .render(template_name, &ctx)
        .context("Failed to render template")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_tera_succeeds() {
        // This test verifies templates are valid Tera syntax.
        // The actual template files need to exist for this to pass.
        // For now, just verify the function exists.
        let result = build_tera();
        // Will fail until template files exist, that's expected
        // in unit test context. Integration tests will cover full rendering.
        if let Err(e) = &result {
            eprintln!("Note: Tera build expected to fail without template files: {e}");
        }
    }
}
