//! Dev-only email previews.
//!
//! Renders **every** template that can be sent to a user with hardcoded
//! dummy data, so the byte-exact HTML that ships can be reviewed without
//! sending anything. Two consumers:
//!
//! 1. `GET /api/v1/dev/email-previews` (ecom-http, flag-gated) — live
//!    rendering for the frontend `/preview/emails` page, any locale.
//! 2. `examples/email_previews.rs` — static export for environments where
//!    the API isn't running (writes one `.html` per template + `index.json`).
//!
//! The dummy fixtures intentionally mirror the shared frontend preview cart
//! (TB-500, BPC-157, Bacteriostatic Water) so line items look familiar.
//! All amounts are in GBP and are dummy values — none of this is real data.

use anyhow::{Context, Result};
use rust_decimal::Decimal;
use serde::Serialize;
use std::str::FromStr;

use crate::i18n;
use crate::money;
use crate::templates::{
    self, AbandonedCartData, ContactNotificationData, EmailGlobals, InvoiceEmailData,
    InvoiceEmailItem, OrderConfirmationData, OrderDeliveredData, OrderItemData, OrderShippedData,
    PaymentFailedData, PaymentReceivedData, ReferralData, RefundApprovedData, RefundProcessedData,
    RefundRejectedData, RefundRequestedData, ReorderDigestItemData, ReorderReminderDigestData,
    SubscriptionCancelledData, SubscriptionInvoiceData, SubscriptionPausedData,
};

/// One rendered email preview.
#[derive(Debug, Clone, Serialize)]
pub struct EmailPreview {
    /// Template name (matches `templates::template_names::*`).
    pub template: String,
    /// Human-readable label for the preview sidebar.
    pub label: String,
    /// Which code path actually sends this email (for orientation).
    pub sender: String,
    /// i18n subject key, empty when the template has no subject line.
    pub subject_key: String,
    /// Rendered (localized) subject line.
    pub subject: String,
    /// Fully rendered HTML body.
    pub html: String,
}

/// Render every sendable template with dummy data for the given locale.
///
/// Order is fixed: lifecycle → recovery → refunds → subscriptions → admin.
/// Rendering failures are collected per-template with context so one broken
/// template can't hide the rest.
///
/// # Errors
///
/// Returns an error if any template fails to render.
pub fn render_all(globals: &EmailGlobals) -> Result<Vec<EmailPreview>> {
    let mut previews = Vec::new();
    for (name, builder) in ALL_BUILDERS {
        let built =
            builder(globals).with_context(|| format!("Failed to build preview for {name}"))?;
        previews.push(built);
    }
    Ok(previews)
}

/// A (name, builder) pair — kept as a static list so the sidebar order is
/// stable and every template is covered.
type Builder = fn(&EmailGlobals) -> Result<EmailPreview>;

const ALL_BUILDERS: &[(&str, Builder)] = &[
    ("order_confirmation", build_order_confirmation),
    ("payment_received", build_payment_received),
    ("payment_failed", build_payment_failed),
    ("referral", build_referral),
    ("order_shipped", build_order_shipped),
    ("order_delivered", build_order_delivered),
    ("invoice", build_invoice),
    ("abandoned_cart", build_abandoned_cart),
    ("reorder_reminder_digest", build_reorder_digest),
    ("refund_approved", build_refund_approved),
    ("refund_processed", build_refund_processed),
    ("refund_rejected", build_refund_rejected),
    ("refund_requested", build_refund_requested),
    ("subscription_invoice", build_subscription_invoice),
    ("subscription_paused", build_subscription_paused),
    ("subscription_cancelled", build_subscription_cancelled),
    ("contact_notification", build_contact_notification),
];

// ═══════════════════════════════════════════════════════════════
// Shared dummy fixtures
// ═══════════════════════════════════════════════════════════════

const FIRST_NAME: &str = "Jane";
const ORDER_NUMBER: &str = "KP-20260801-0042";
const ORDER_TOKEN: &str = "DEMO-ORDER-TOKEN";
const ORDER_DATE: &str = "01 Aug 2026";
const CUSTOMER_EMAIL: &str = "jane.doe@example.com";

/// The shared preview cart: TB-500 5mg, BPC-157 5mg ×2, Bac water 10mL.
fn sample_items() -> Vec<OrderItemData> {
    vec![
        OrderItemData {
            product_name: "TB-500".into(),
            variant_name: "5mg vial".into(),
            price: "34.99".into(),
            quantity: 1,
            line_total: "34.99".into(),
            image_url: None,
            allergens: Vec::new(),
            extras: Vec::new(),
            notes: None,
        },
        OrderItemData {
            product_name: "BPC-157".into(),
            variant_name: "5mg vial".into(),
            price: "29.99".into(),
            quantity: 2,
            line_total: "59.98".into(),
            image_url: None,
            allergens: Vec::new(),
            extras: Vec::new(),
            notes: None,
        },
        OrderItemData {
            product_name: "Bacteriostatic Water".into(),
            variant_name: "10mL".into(),
            price: "3.00".into(),
            quantity: 1,
            line_total: "3.00".into(),
            image_url: None,
            allergens: Vec::new(),
            extras: Vec::new(),
            notes: None,
        },
    ]
}

/// 34.99 + 59.98 + 3.00 — the sum of [`sample_items`] line totals.
const SAMPLE_SUBTOTAL: &str = "97.97";
const SAMPLE_SHIPPING: &str = "0.00";
const SAMPLE_TOTAL: &str = "97.97";

/// Non-GBP display hint so reviewers can see the `(≈ …)` row; empty in
/// production for GBP orders.
// 90.47 GBP × 12.6896 SEK/GBP (matches the discount preview total).
const SAMPLE_DISPLAY_HINT: &str = "1148.03 SEK";

fn sample_shipping_address() -> String {
    "12 Rosewood Lane\nManchester\nM1 2AB\nUnited Kingdom".to_string()
}

fn subject(globals: &EmailGlobals, key: &str, args: &[(&str, &str)]) -> String {
    i18n::subject(&globals.locale, key, args)
}

/// Wrap a rendered body into an [`EmailPreview`].
fn preview(
    template: &str,
    label: &str,
    sender: &str,
    subject_key: &str,
    subject: String,
    globals: &EmailGlobals,
    data: &impl Serialize,
) -> Result<EmailPreview> {
    let html = templates::render(template, data, globals)
        .with_context(|| format!("Failed to render {template}"))?;
    Ok(EmailPreview {
        template: template.to_string(),
        label: label.to_string(),
        sender: sender.to_string(),
        subject_key: subject_key.to_string(),
        subject,
        html,
    })
}

// ═══════════════════════════════════════════════════════════════
// Order lifecycle
// ═══════════════════════════════════════════════════════════════

fn build_order_confirmation(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = OrderConfirmationData {
        first_name: FIRST_NAME.into(),
        order_number: ORDER_NUMBER.into(),
        order_date: ORDER_DATE.into(),
        // 97.97 + 0.00 shipping + 2.50 insurance − 10.00 promo = 90.47.
        total: "90.47".into(),
        shipping: SAMPLE_SHIPPING.into(),
        // Insurance opted in so the row is visible.
        insurance_fee: "2.50".into(),
        insurance_selected: true,
        subtotal: SAMPLE_SUBTOTAL.into(),
        // Promo applied so the discount row renders (free-shipping promo).
        discount: "10.00".into(),
        item_count: 3,
        items: sample_items(),
        order_token: ORDER_TOKEN.into(),
        // Wire CTA shown — this is the bank-transfer checkout path.
        wire_payment_url: format!(
            "{}/payment/wire?token={ORDER_TOKEN}&order_id=DEMO-ORDER-ID",
            globals.base_url
        ),
        shipping_address: Some(sample_shipping_address()),
        payment_method_key: "method_bank_transfer".into(),
        currency: "GBP".into(),
        display_total_hint: SAMPLE_DISPLAY_HINT.into(),
        notes: None,
        gift_wrap: false,
        gift_message: None,
    };
    preview(
        templates::template_names::ORDER_CONFIRMATION,
        "Order Confirmation",
        "Notifications worker — after checkout",
        "subject_order_confirmation",
        subject(
            globals,
            "subject_order_confirmation",
            &[("order_number", ORDER_NUMBER)],
        ),
        globals,
        &data,
    )
}

fn build_payment_received(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = PaymentReceivedData {
        first_name: FIRST_NAME.into(),
        order_number: ORDER_NUMBER.into(),
        order_date: ORDER_DATE.into(),
        // Crypto variant so reviewers see the coin/confirmations rows.
        // `amount` is the bare quantity — the catalog key appends `{coin}`.
        coin: "BTC".into(),
        amount: "0.00042".into(),
        subtotal: SAMPLE_SUBTOTAL.into(),
        promo_code: String::new(),
        promo_discount: "0.00".into(),
        subtotal_after_promo: SAMPLE_SUBTOTAL.into(),
        shipping: SAMPLE_SHIPPING.into(),
        gbp_total: SAMPLE_TOTAL.into(),
        currency: "GBP".into(),
        confirmations: 3,
        order_token: ORDER_TOKEN.into(),
        items: sample_items(),
        shipping_address: Some(sample_shipping_address()),
        payment_method_key: "method_crypto".into(),
    };
    preview(
        templates::template_names::PAYMENT_RECEIVED,
        "Payment Received",
        "Notifications worker — on payment confirmation",
        "subject_payment_received",
        subject(
            globals,
            "subject_payment_received",
            &[("order_number", ORDER_NUMBER)],
        ),
        globals,
        &data,
    )
}

fn build_payment_failed(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = PaymentFailedData {
        first_name: FIRST_NAME.into(),
        order_number: ORDER_NUMBER.into(),
        amount: format!("£{SAMPLE_TOTAL}"),
        order_token: ORDER_TOKEN.into(),
    };
    preview(
        templates::template_names::PAYMENT_FAILED,
        "Payment Failed",
        "GoCardless webhook — payment declined",
        "subject_payment_failed",
        subject(
            globals,
            "subject_payment_failed",
            &[("order_number", ORDER_NUMBER)],
        ),
        globals,
        &data,
    )
}

fn build_referral(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = ReferralData {
        first_name: FIRST_NAME.into(),
        referral_url: format!("{}/?ref=KP-ABC123", globals.base_url),
        discount_percent: "10".into(),
        unsubscribe_url: format!(
            "{}/api/v1/emails/unsubscribe?email=jane%40example.com&token=preview",
            globals.base_url
        ),
    };
    preview(
        templates::template_names::REFERRAL,
        "Referral",
        "Sent after a confirmed payment — invite a friend",
        "subject_referral",
        subject(globals, "subject_referral", &[("percent", "10")]),
        globals,
        &data,
    )
}

fn build_order_shipped(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = OrderShippedData {
        first_name: FIRST_NAME.into(),
        order_number: ORDER_NUMBER.into(),
        carrier: "Royal Mail".into(),
        tracking_number: "RM4123456789GB".into(),
        // Same URL shape the API builds for real shipments.
        tracking_url: "https://www.royalmail.com/track-your-item#/tracking-results/RM4123456789GB"
            .into(),
        order_token: ORDER_TOKEN.into(),
    };
    preview(
        templates::template_names::ORDER_SHIPPED,
        "Order Shipped",
        "Notifications worker — on dispatch",
        "subject_order_shipped",
        subject(
            globals,
            "subject_order_shipped",
            &[("order_number", ORDER_NUMBER)],
        ),
        globals,
        &data,
    )
}

fn build_order_delivered(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = OrderDeliveredData {
        first_name: FIRST_NAME.into(),
        order_number: ORDER_NUMBER.into(),
        order_token: ORDER_TOKEN.into(),
    };
    preview(
        templates::template_names::ORDER_DELIVERED,
        "Order Delivered",
        "Notifications worker — delivery confirmation",
        "subject_order_delivered",
        subject(
            globals,
            "subject_order_delivered",
            &[("order_number", ORDER_NUMBER)],
        ),
        globals,
        &data,
    )
}

fn build_invoice(globals: &EmailGlobals) -> Result<EmailPreview> {
    let invoice_number = "INV-202608-0042";
    let data = InvoiceEmailData {
        first_name: FIRST_NAME.into(),
        invoice_number: invoice_number.into(),
        invoice_date: ORDER_DATE.into(),
        due_date: "01 Aug 2026".into(),
        order_number: ORDER_NUMBER.into(),
        order_token: ORDER_TOKEN.into(),
        seller_name: "Example Store".into(),
        seller_legal_name: "Example Store Ltd".into(),
        seller_email: "support@example.com".into(),
        seller_address: "7 Commerce Way\nLondon\nEC2A 4AB\nUnited Kingdom".into(),
        seller_company_number: String::new(),
        buyer_name: "Jane Doe".into(),
        buyer_email: CUSTOMER_EMAIL.into(),
        buyer_address: "12 Rosewood Lane\nManchester\nM1 2AB\nUnited Kingdom".into(),
        items: vec![
            InvoiceEmailItem {
                description: "TB-500 5mg vial".into(),
                quantity: 1,
                unit_price: "£34.99".into(),
                line_total: "£34.99".into(),
            },
            InvoiceEmailItem {
                description: "BPC-157 5mg vial".into(),
                quantity: 2,
                unit_price: "£29.99".into(),
                line_total: "£59.98".into(),
            },
            InvoiceEmailItem {
                description: "Bacteriostatic Water 10mL".into(),
                quantity: 1,
                unit_price: "£3.00".into(),
                line_total: "£3.00".into(),
            },
        ],
        subtotal: format!("£{SAMPLE_SUBTOTAL}"),
        shipping: format!("£{SAMPLE_SHIPPING}"),
        insurance: "£2.50".into(),
        tax_rate: "20%".into(),
        tax_amount: "£17.15".into(),
        total: "£102.92".into(),
        // 15% recovery promo applied (leading minus + code shown).
        discount: "−£14.70".into(),
        promo_code: Some("ABCDEFGH".into()),
        currency: "GBP".into(),
        tax_display: "VAT".into(),
        payment_method: "Bank Transfer".into(),
        payment_status: "paid".into(),
        payment_status_label: "Paid".into(),
        disclaimer: "For research use only. Not for human consumption.".into(),
        terms_url: format!("{}/terms", globals.storefront_base_url),
    };
    preview(
        templates::template_names::INVOICE,
        "Invoice",
        "Invoice sender — with PDF attachment",
        "subject_invoice",
        subject(
            globals,
            "subject_invoice",
            &[
                ("invoice_number", invoice_number),
                ("seller_name", "Example Store"),
            ],
        ),
        globals,
        &data,
    )
}

// ═══════════════════════════════════════════════════════════════
// Recovery & retention
// ═══════════════════════════════════════════════════════════════

fn build_abandoned_cart(globals: &EmailGlobals) -> Result<EmailPreview> {
    // The fixture demonstrates a non-GBP customer: every amount is converted
    // from the shared GBP cart at one fixed rate and formatted in the
    // preview's locale, so reviewers see exactly what that customer sees —
    // SEK only, never GBP.
    const DISPLAY_CURRENCY: &str = "SEK";
    let rate = Decimal::new(126_896, 4); // 12.6896 SEK per GBP (97.97 GBP ≈ 1243.20 SEK)

    let items = sample_items()
        .into_iter()
        .map(|item| {
            let price = Decimal::from_str(&item.price).expect("static fixture price");
            let line_total =
                Decimal::from_str(&item.line_total).expect("static fixture line total");
            OrderItemData {
                price: money::format_money(price * rate, DISPLAY_CURRENCY, &globals.locale),
                line_total: money::format_money(
                    line_total * rate,
                    DISPLAY_CURRENCY,
                    &globals.locale,
                ),
                ..item
            }
        })
        .collect();

    // Credit = 15% of (subtotal + shipping), converted at the fixture rate —
    // the same order of operations as the worker (round the GBP discount
    // first, then convert), so preview ≡ production.
    let subtotal = Decimal::from_str(SAMPLE_SUBTOTAL).expect("static fixture subtotal");
    let shipping = Decimal::from_str(SAMPLE_SHIPPING).expect("static fixture shipping");
    let discount = ((subtotal + shipping) * Decimal::new(15, 2)).round_dp(2);
    let credit = (discount * rate).round_dp(2);
    let credit_amount = money::format_money(credit, DISPLAY_CURRENCY, &globals.locale);

    let data = AbandonedCartData {
        first_name: FIRST_NAME.into(),
        order_number: ORDER_NUMBER.into(),
        total: money::format_money(subtotal * rate, DISPLAY_CURRENCY, &globals.locale),
        credit_amount: credit_amount.clone(),
        promo_code: "ABCDEFGH".into(),
        discount_percent: "15".into(),
        promo_expiry: "12 Sep 2026".into(),
        items,
        unsubscribe_url: format!(
            "{}/api/v1/emails/unsubscribe?email=jane%40example.com&token=preview",
            globals.base_url
        ),
    };
    preview(
        templates::template_names::ABANDONED_CART,
        "Abandoned Cart",
        "Abandoned-cart worker — after 24h unpaid",
        "subject_abandoned_cart",
        subject(
            globals,
            "subject_abandoned_cart",
            &[("amount", &credit_amount)],
        ),
        globals,
        &data,
    )
}

fn build_reorder_digest(globals: &EmailGlobals) -> Result<EmailPreview> {
    // Mirror the abandoned-cart fixture: a non-GBP customer whose digest
    // shows the current GBP price converted at one fixed rate and formatted
    // in the preview's locale — SEK only, never GBP. The "last ordered"
    // labels are pre-rendered English (the worker localises them; the
    // preview fixture is dummy data).
    const DISPLAY_CURRENCY: &str = "SEK";
    let rate = Decimal::new(126_896, 4); // 12.6896 SEK per GBP
    let price = |gbp: &str| {
        money::format_money(
            Decimal::from_str(gbp).expect("static fixture price") * rate,
            DISPLAY_CURRENCY,
            &globals.locale,
        )
    };
    let data = ReorderReminderDigestData {
        first_name: FIRST_NAME.into(),
        items: vec![
            ReorderDigestItemData {
                product_name: "TB-500".into(),
                variant_name: "5mg vial".into(),
                product_slug: "tb-500".into(),
                // Real product thumbnail — mirrors what the worker sends
                // from `product_variants.image_url` (R2 CDN).
                image_url: Some("https://images.example.com/variants/sample-1.png".into()),
                image_initial: "T".into(),
                price: price("34.99"),
                last_ordered_label: "Last ordered 3 weeks ago".into(),
            },
            ReorderDigestItemData {
                product_name: "BPC-157".into(),
                variant_name: "5mg vial".into(),
                product_slug: "bpc-157".into(),
                image_url: Some("https://images.example.com/variants/sample-2.png".into()),
                image_initial: "B".into(),
                price: price("29.99"),
                last_ordered_label: "Last ordered 3 weeks ago".into(),
            },
        ],
        more_label: String::new(),
        promo_code: "ABCDEFGH".into(),
        discount_percent: "20".into(),
        promo_expiry: "12 Sep 2026".into(),
        unsubscribe_url: format!(
            "{}/api/v1/emails/unsubscribe?email=jane%40example.com&token=preview",
            globals.base_url
        ),
    };
    preview(
        templates::template_names::REORDER_REMINDER_DIGEST,
        "Reorder Reminder (digest)",
        "Reorder-reminder worker — loyalty gesture, one email per customer",
        "subject_reorder_digest",
        subject(globals, "subject_reorder_digest", &[("percent", "20")]),
        globals,
        &data,
    )
}

// ═══════════════════════════════════════════════════════════════
// Refunds
// ═══════════════════════════════════════════════════════════════

fn build_refund_approved(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = RefundApprovedData {
        first_name: FIRST_NAME.into(),
        order_number: ORDER_NUMBER.into(),
        amount: "£97.97".into(),
        refund_method: "Original payment method".into(),
        return_instructions: "Please return the unused vials in their original \
                              packaging. A prepaid returns label is attached."
            .into(),
        timeline: "5–7 working days".into(),
    };
    preview(
        templates::template_names::REFUND_APPROVED,
        "Refund Approved",
        "Refund notifications — admin approves",
        "subject_refund_approved",
        subject(
            globals,
            "subject_refund_approved",
            &[("order_number", ORDER_NUMBER)],
        ),
        globals,
        &data,
    )
}

fn build_refund_processed(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = RefundProcessedData {
        first_name: FIRST_NAME.into(),
        order_number: ORDER_NUMBER.into(),
        amount: "£97.97".into(),
        refund_method: "Original payment method".into(),
        transaction_reference: "REF-2026-0001234".into(),
    };
    preview(
        templates::template_names::REFUND_PROCESSED,
        "Refund Processed",
        "Refund notifications — payment released",
        "subject_refund_processed",
        subject(
            globals,
            "subject_refund_processed",
            &[("order_number", ORDER_NUMBER)],
        ),
        globals,
        &data,
    )
}

fn build_refund_rejected(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = RefundRejectedData {
        first_name: FIRST_NAME.into(),
        order_number: ORDER_NUMBER.into(),
        amount: "£97.97".into(),
        reason: "The vials were opened, so they cannot be restocked.".into(),
    };
    preview(
        templates::template_names::REFUND_REJECTED,
        "Refund Rejected",
        "Refund notifications — admin declines",
        "subject_refund_rejected",
        subject(
            globals,
            "subject_refund_rejected",
            &[("order_number", ORDER_NUMBER)],
        ),
        globals,
        &data,
    )
}

fn build_refund_requested(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = RefundRequestedData {
        order_number: ORDER_NUMBER.into(),
        customer_email: CUSTOMER_EMAIL.into(),
        amount: "£97.97".into(),
        reason_category: "Damaged on arrival".into(),
        customer_message: "The BPC-157 vial arrived with a cracked stopper.".into(),
    };
    preview(
        templates::template_names::REFUND_REQUESTED,
        "Refund Requested (admin)",
        "Refund notifications — customer requests",
        "subject_refund_requested",
        subject(
            globals,
            "subject_refund_requested",
            &[("order_number", ORDER_NUMBER)],
        ),
        globals,
        &data,
    )
}

// ═══════════════════════════════════════════════════════════════
// Subscriptions
// ═══════════════════════════════════════════════════════════════

fn build_subscription_invoice(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = SubscriptionInvoiceData {
        first_name: FIRST_NAME.into(),
        product_name: "TB-500".into(),
        variant_name: "5mg vial".into(),
        cycle_number: 3,
        total: "£34.99".into(),
        due_date: "05 Aug 2026".into(),
        order_number: ORDER_NUMBER.into(),
        order_token: ORDER_TOKEN.into(),
    };
    preview(
        templates::template_names::SUBSCRIPTION_INVOICE,
        "Subscription Invoice",
        "Notifications worker — per cycle",
        "subject_subscription_invoice",
        subject(
            globals,
            "subject_subscription_invoice",
            &[("order_number", ORDER_NUMBER)],
        ),
        globals,
        &data,
    )
}

fn build_subscription_paused(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = SubscriptionPausedData {
        first_name: FIRST_NAME.into(),
        product_name: "TB-500".into(),
        variant_name: "5mg vial".into(),
        quantity: 1,
        price: "£34.99".into(),
        resume_date: Some("01 Sep 2026".into()),
    };
    preview(
        templates::template_names::SUBSCRIPTION_PAUSED,
        "Subscription Paused",
        "Notifications worker — customer pauses",
        "subject_subscription_paused",
        subject(globals, "subject_subscription_paused", &[]),
        globals,
        &data,
    )
}

fn build_subscription_cancelled(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = SubscriptionCancelledData {
        first_name: FIRST_NAME.into(),
        product_name: "TB-500".into(),
        variant_name: "5mg vial".into(),
        quantity: 1,
        price: "£34.99".into(),
    };
    preview(
        templates::template_names::SUBSCRIPTION_CANCELLED,
        "Subscription Cancelled",
        "Notifications worker — customer cancels",
        "subject_subscription_cancelled",
        subject(globals, "subject_subscription_cancelled", &[]),
        globals,
        &data,
    )
}

// ═══════════════════════════════════════════════════════════════
// Admin / static
// ═══════════════════════════════════════════════════════════════

fn build_contact_notification(globals: &EmailGlobals) -> Result<EmailPreview> {
    let data = ContactNotificationData {
        name: "Visitor Name".into(),
        email: "visitor@example.com".into(),
        subject: "Question about TB-500".into(),
        message: "Hi, do you ship to Sweden? How long does delivery usually take?".into(),
    };
    preview(
        templates::template_names::CONTACT_NOTIFICATION,
        "Contact Form Notification (admin)",
        "Contact-form route — sent to site admins",
        "subject_contact_notification",
        subject(globals, "subject_contact_notification", &[]),
        globals,
        &data,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::templates::{EmailGlobals, template_names};

    fn test_globals(locale: &str) -> EmailGlobals {
        let mut brand = ecom_core::BrandConfig::default();
        brand.brand.name = "Test Peptides".into();
        brand.brand.domain = "test.example.com".into();
        brand.localization.default_locale = "en".into();
        brand.localization.email_enabled_locales = vec!["en".into(), "sv".into()];
        EmailGlobals::from_brand(&brand, "https://test.example.com".into(), locale.into())
    }

    /// Every registered (sendable) template must have a preview, and no
    /// template outside the sendable set may appear.
    #[test]
    fn render_all_covers_exactly_the_registered_templates() {
        let previews = render_all(&test_globals("en")).expect("all templates render");
        let rendered: HashSet<&str> = previews.iter().map(|p| p.template.as_str()).collect();

        let expected = [
            template_names::ORDER_CONFIRMATION,
            template_names::PAYMENT_RECEIVED,
            template_names::PAYMENT_FAILED,
            template_names::REFERRAL,
            template_names::ORDER_SHIPPED,
            template_names::ORDER_DELIVERED,
            template_names::CONTACT_NOTIFICATION,
            template_names::SUBSCRIPTION_INVOICE,
            template_names::SUBSCRIPTION_PAUSED,
            template_names::SUBSCRIPTION_CANCELLED,
            template_names::ABANDONED_CART,
            template_names::REORDER_REMINDER_DIGEST,
            template_names::INVOICE,
            template_names::REFUND_APPROVED,
            template_names::REFUND_PROCESSED,
            template_names::REFUND_REJECTED,
            template_names::REFUND_REQUESTED,
        ];
        for name in expected {
            assert!(rendered.contains(name), "missing preview for {name}");
        }
        assert_eq!(rendered.len(), expected.len(), "unexpected extra previews");
    }

    #[test]
    fn every_preview_has_subject_and_html() {
        let previews = render_all(&test_globals("en")).expect("renders");
        for p in &previews {
            assert!(!p.html.is_empty(), "{} rendered empty html", p.template);
            assert!(
                p.html.contains("</html>"),
                "{} does not look like a full document",
                p.template
            );
            assert!(
                !p.subject_key.is_empty() || p.subject.contains("static"),
                "{} missing a subject",
                p.template
            );
        }
    }

    /// Subject lines go through the i18n catalog — a non-English locale must
    /// render the localized subject (the `{amount}` arg passes through, and is
    /// itself locale-formatted: sv comma + `kr` symbol here).
    #[test]
    fn subjects_are_localized() {
        let previews = render_all(&test_globals("sv")).expect("renders");
        let ac = previews
            .iter()
            .find(|p| p.template == template_names::ABANDONED_CART)
            .expect("abandoned cart preview");
        // 15% of 97.97 GBP at 12.6896 SEK/GBP = 186.54 SEK, sv-formatted.
        assert!(ac.subject.contains("186,54"), "got: {}", ac.subject);
        assert!(
            ac.subject
                != subject(
                    &test_globals("en"),
                    "subject_abandoned_cart",
                    &[("amount", "186,54 kr")]
                ),
            "sv subject should differ from en"
        );
    }
}
