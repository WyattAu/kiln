//! Invoice sending pipeline.
//!
//! Combines the PDF generator ([`crate::invoice_generator`]) with the branded
//! email template and Resend API to deliver tax/VAT-compliant invoices on order
//! or payment completion.
//!
//! Flow: `build_invoice_data` → [`InvoiceData`] → `generate_pdf` →
//! `send_invoice_email` (renders the Tera template + attaches the PDF).
//!
//! Attachments require a direct Resend API call (the bounded HTML-only queue
//! cannot transport binary blobs), so [`InvoiceSender`] holds an optional
//! [`EmailClient`]. When no client is configured it falls back to enqueueing
//! the rendered HTML without the attachment (logged as a warning).

use std::sync::Arc;

use anyhow::{Context, Result};
use chrono::Utc;
use ecom_db::repositories::order_repo::{OrderItemRow, OrderRepo, OrderRow};
use ecom_email::templates::{EmailGlobals, InvoiceEmailData, InvoiceEmailItem};
use ecom_email::{Attachment, EmailClient};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use crate::email_queue::EmailSender;
use crate::invoice_generator::{self, InvoiceData, InvoiceLineItem};

/// Brand/seller context required to populate the seller side of an invoice.
///
/// Built once from `BrandConfig` / `Config` and reused for every invoice.
#[derive(Debug, Clone)]
pub struct BrandInfo {
    /// Trading name shown in the header.
    pub name: String,
    /// Legal entity name.
    pub legal_name: String,
    /// Contact email.
    pub email: String,
    /// Registered office address (multi-line, `\n`-separated).
    pub address: String,
    /// Companies House number (or equivalent).
    pub company_number: String,
    /// Default tax rate, e.g. `0.20` for 20% VAT.
    pub tax_rate: Decimal,
    /// Display name for the tax regime (`VAT`, `Sales Tax`, `MwSt`, ...).
    pub tax_display_name: String,
    /// Currency code (`GBP`, `EUR`, ...).
    pub currency: String,
    /// Regulatory disclaimer.
    pub disclaimer: String,
    /// Terms-of-service URL.
    pub terms_url: String,
    /// PNG logo bytes rendered in the invoice header (empty = text wordmark).
    /// `Arc<[u8]>` keeps `BrandInfo` cheap to clone — `AppState` (which holds
    /// it) is deep-cloned per request by the axum middleware stack, and a
    /// plain `Vec<u8>` copy of the ~80 KB logo per clone was driving jemalloc
    /// into geometrically growing, never-released arena extents (OOMs).
    pub logo: Option<Arc<[u8]>>,
}
/// Orchestrates invoice generation and delivery.
pub struct InvoiceSender {
    /// Direct Resend client — required for sending PDF attachments.
    email_client: Option<EmailClient>,
    /// Bounded HTML-only queue — fallback when no client is configured.
    email_sender: EmailSender,
    brand: BrandInfo,
    /// Brand-wide values injected into every rendered email template.
    email_globals: Arc<EmailGlobals>,
}

impl InvoiceSender {
    /// Create a new invoice sender with full attachment support.
    #[must_use]
    pub const fn new(
        email_client: Option<EmailClient>,
        email_sender: EmailSender,
        brand: BrandInfo,
        email_globals: Arc<EmailGlobals>,
    ) -> Self {
        Self {
            email_client,
            email_sender,
            brand,
            email_globals,
        }
    }

    /// Assemble [`InvoiceData`] for an order, applying the brand's tax regime.
    ///
    /// # Errors
    ///
    /// Returns an error if the order or its items cannot be loaded.
    pub async fn build_invoice_data(
        &self,
        order_id: Uuid,
        invoice_number: &str,
        pool: &PgPool,
    ) -> Result<InvoiceData> {
        let repo = OrderRepo::new(pool.clone());
        let order = repo
            .find_by_id(order_id)
            .await
            .context("Failed to load order for invoice")?
            .with_context(|| format!("Order {order_id} not found for invoice"))?;

        let items = repo
            .get_items(order_id)
            .await
            .context("Failed to load order items for invoice")?;

        Ok(self.build_from_order(invoice_number, &order, &items))
    }

    /// Build the [`InvoiceData`] struct from already-loaded order rows.
    ///
    /// Exposed so callers that already hold the order (e.g. the order-creation
    /// handler) can avoid a redundant DB round-trip.
    #[must_use]
    pub fn build_from_order(
        &self,
        invoice_number: &str,
        order: &OrderRow,
        items: &[OrderItemRow],
    ) -> InvoiceData {
        assemble_invoice_data(invoice_number, order, items, &self.brand)
    }

    /// Render the PDF bytes for an invoice.
    ///
    /// # Errors
    ///
    /// Returns an error if PDF generation fails.
    pub fn generate_pdf(&self, data: &InvoiceData) -> Result<Vec<u8>> {
        invoice_generator::generate_invoice_pdf(data)
    }

    /// Send the branded invoice email with the PDF attached.
    ///
    /// Uses the direct Resend client (which supports attachments). If no client
    /// is configured, falls back to enqueueing the HTML body without the
    /// attachment and logs a warning.
    ///
    /// `locale` is the customer's preferred language (from `orders.locale`).
    /// Used to render the body via the `t()` Tera function and to compose
    /// the subject line via `ecom_email::i18n::subject`.
    ///
    /// # Errors
    ///
    /// Returns an error if template rendering or sending fails.
    pub async fn send_invoice_email(
        &self,
        data: &InvoiceData,
        pdf_bytes: &[u8],
        order_token: &str,
        locale: &str,
    ) -> Result<()> {
        let globals = self.email_globals.with_locale(locale.to_string());
        let html = render_invoice_html(data, order_token, &self.brand.tax_display_name, &globals)?;
        let subject = ecom_email::i18n::subject(
            &globals.locale,
            "subject_invoice",
            &[
                ("invoice_number", &data.invoice_number),
                ("seller_name", &data.seller_name),
            ],
        );

        if let Some(client) = &self.email_client {
            let attachment =
                Attachment::from_bytes(&format!("{}.pdf", data.invoice_number), pdf_bytes);
            client
                .send_with_attachments(&data.buyer_email, &subject, &html, vec![attachment])
                .await
                .context("Failed to send invoice email with attachment via Resend")?;
            tracing::info!(
                order_id = %data.order_id,
                invoice_number = %data.invoice_number,
                "Invoice email sent with PDF attachment"
            );
        } else {
            tracing::warn!(
                order_id = %data.order_id,
                invoice_number = %data.invoice_number,
                "No EmailClient configured — sending invoice HTML without PDF attachment"
            );
            self.email_sender
                .send(&data.buyer_email, &subject, &html)
                .await
                .context("Failed to enqueue invoice email")?;
            tracing::info!(
                order_id = %data.order_id,
                invoice_number = %data.invoice_number,
                "Invoice email (HTML only) enqueued"
            );
        }

        Ok(())
    }
}

/// Assemble [`InvoiceData`] from loaded order rows and brand context.
///
/// This is a free function (not tied to [`InvoiceSender`]) so that callers which
/// only need a PDF (e.g. the admin download endpoint) can build invoice data
/// without constructing a full sender + email pipeline.
#[must_use]
pub fn assemble_invoice_data(
    invoice_number: &str,
    order: &OrderRow,
    items: &[OrderItemRow],
    brand: &BrandInfo,
) -> InvoiceData {
    let line_items: Vec<InvoiceLineItem> = items
        .iter()
        .map(|i| InvoiceLineItem {
            description: format!("{} — {}", i.product_name, i.variant_name),
            quantity: i.quantity,
            unit_price: i.price,
            line_total: i.price * Decimal::from(i.quantity),
            tax_rate: brand.tax_rate,
        })
        .collect();

    let subtotal = order.subtotal;
    let discount = order.discount_amount;
    // Shipping is a separate line on the totals; it is also taxed at the
    // standard rate per UK/EU rules. The insurance fee is likewise a separate
    // taxable line (net of tax) and is included in the gross. The promo
    // discount is subtracted from the net so the invoice total matches what
    // the customer actually paid.
    let net = subtotal + order.shipping_cost + order.insurance_fee - discount;
    let tax_amount = (net * brand.tax_rate).round_dp(2);
    // Recompute the gross so the invoice is internally consistent even if
    // the stored `total` was stored tax-inclusive.
    let total = net + tax_amount;

    let now = Utc::now();
    // Due immediately for completed/paid orders; net-30 otherwise.
    let due_date = match order.status.as_str() {
        "paid" | "delivered" | "shipped" | "completed" => now,
        _ => now + chrono::Duration::days(30),
    };

    InvoiceData {
        invoice_number: invoice_number.to_string(),
        invoice_date: now,
        due_date,
        seller_name: brand.name.clone(),
        seller_legal_name: brand.legal_name.clone(),
        seller_email: brand.email.clone(),
        seller_address: brand.address.clone(),
        seller_company_number: brand.company_number.clone(),
        buyer_name: format!("{} {}", order.first_name, order.last_name)
            .trim()
            .to_string(),
        buyer_email: order.email.clone(),
        buyer_address: order.shipping_address.clone(),
        order_number: order.order_number.clone(),
        order_id: order.id,
        items: line_items,
        subtotal,
        shipping_cost: order.shipping_cost,
        insurance_fee: order.insurance_fee,
        tax_rate: brand.tax_rate,
        tax_amount,
        total,
        currency: brand.currency.clone(),
        payment_method: payment_method_label(&order.payment_method).to_string(),
        payment_status: order.status.clone(),
        disclaimer: brand.disclaimer.clone(),
        terms_url: brand.terms_url.clone(),
        discount_amount: discount,
        promo_code: order.promo_code.clone(),
        logo: brand.logo.clone(), // Arc bump — no byte copy (OOM fix)
    }
}

/// Render the invoice Tera template into HTML.
fn render_invoice_html(
    data: &InvoiceData,
    order_token: &str,
    tax_display_name: &str,
    globals: &EmailGlobals,
) -> Result<String> {
    let email_data = InvoiceEmailData {
        first_name: data
            .buyer_name
            .split_whitespace()
            .next()
            .unwrap_or("Customer")
            .to_string(),
        invoice_number: data.invoice_number.clone(),
        invoice_date: data.invoice_date.format("%d %b %Y").to_string(),
        due_date: data.due_date.format("%d %b %Y").to_string(),
        order_number: data.order_number.clone(),
        order_token: order_token.to_string(),
        seller_name: data.seller_name.clone(),
        seller_legal_name: data.seller_legal_name.clone(),
        seller_email: data.seller_email.clone(),
        seller_address: data.seller_address.clone(),
        seller_company_number: data.seller_company_number.clone(),
        buyer_name: data.buyer_name.clone(),
        buyer_email: data.buyer_email.clone(),
        buyer_address: flatten_address(data.buyer_address.as_ref()),
        items: data
            .items
            .iter()
            .map(|i| InvoiceEmailItem {
                description: i.description.clone(),
                quantity: i.quantity,
                unit_price: format_money(&data.currency, i.unit_price),
                line_total: format_money(&data.currency, i.line_total),
            })
            .collect(),
        subtotal: format_money(&data.currency, data.subtotal),
        shipping: format_money(&data.currency, data.shipping_cost),
        insurance: if data.insurance_fee > Decimal::ZERO {
            format_money(&data.currency, data.insurance_fee)
        } else {
            String::new()
        },
        tax_rate: tax_pct_label(data.tax_rate),
        tax_amount: format_money(&data.currency, data.tax_amount),
        total: format_money(&data.currency, data.total),
        discount: if data.discount_amount > Decimal::ZERO {
            format!("-{}", format_money(&data.currency, data.discount_amount))
        } else {
            String::new()
        },
        promo_code: data.promo_code.clone(),
        currency: data.currency.clone(),
        tax_display: tax_display_name.to_string(),
        payment_method: data.payment_method.clone(),
        payment_status: data.payment_status.clone(),
        payment_status_label: title_case(&data.payment_status),
        disclaimer: data.disclaimer.clone(),
        terms_url: data.terms_url.clone(),
    };

    ecom_email::templates::render(
        ecom_email::templates::template_names::INVOICE,
        &email_data,
        globals,
    )
    .context("Failed to render invoice email template")
}

/// Format a `Decimal` as `£49.99` / `€12.00` / `$9.50`.
///
/// Always renders two decimal places (`Decimal::from(0)` → `£0.00`, not
/// `£0`) via [`crate::invoice_generator::format_two_dp`].
fn format_money(currency: &str, amount: Decimal) -> String {
    let symbol = match currency.to_uppercase().as_str() {
        "GBP" => "£",
        "EUR" => "€",
        "USD" => "$",
        _ => "",
    };
    format!(
        "{symbol}{}",
        crate::invoice_generator::format_two_dp(amount)
    )
}

/// `0.20` → `"20%"`; `0` → `"0"`.
fn tax_pct_label(rate: Decimal) -> String {
    if rate == Decimal::ZERO {
        return "0".to_string();
    }
    let pct = rate * Decimal::from(100);
    let s = pct.to_string();
    let body = if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    };
    format!("{body}%")
}

fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + chars.as_str()
    })
}

/// Human-readable label for the payment method actually used at checkout.
fn payment_method_label(method: &str) -> &'static str {
    match method {
        "fena" => "Pay by Bank (Fena)",
        "wallid" => "Pay by Bank (Wallid)",
        "crypto" => "Cryptocurrency",
        "wire_transfer" => "Bank Transfer",
        "gocardless" | "gocardless_ibp" => "Direct Debit",
        "stripe" => "Card",
        "paypal" => "PayPal",
        _ => "—",
    }
}

/// Flatten a JSON address object into a multi-line string for the email body.
fn flatten_address(addr: Option<&serde_json::Value>) -> String {
    let Some(addr) = addr else {
        return String::new();
    };
    let mut lines: Vec<String> = Vec::new();
    let mut push = |key: &str| {
        if let Some(v) = addr.get(key).and_then(serde_json::Value::as_str)
            && !v.is_empty()
        {
            lines.push(v.to_string());
        }
    };
    push("line1");
    push("line2");
    push("company");
    push("city");
    push("region");
    push("county");
    push("postcode");
    // Expand a stored ISO alpha-2 country code to its full name.
    if let Some(country) = addr.get("country").and_then(serde_json::Value::as_str) {
        let country = country.trim();
        if !country.is_empty() {
            let label = if country.len() == 2 && country.chars().all(|c| c.is_ascii_alphabetic()) {
                ecom_core::countries::country_name(country)
            } else {
                country.to_string()
            };
            lines.push(label);
        }
    }
    lines.join("\n")
}

/// Shared, cloneable invoice sender passed through Axum state.
pub type SharedInvoiceSender = Arc<InvoiceSender>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tax_pct_label_handles_zero() {
        assert_eq!(tax_pct_label(Decimal::ZERO), "0");
    }

    #[test]
    fn tax_pct_label_handles_whole_percent() {
        assert_eq!(tax_pct_label(Decimal::new(20, 2)), "20%");
    }

    #[test]
    fn tax_pct_label_handles_fractional_percent() {
        assert_eq!(tax_pct_label(Decimal::new(125, 3)), "12.5%");
    }

    #[test]
    fn title_case_capitalises_first_letter() {
        assert_eq!(title_case("paid"), "Paid");
        assert_eq!(title_case(""), "");
    }

    #[test]
    fn format_money_prepends_symbol() {
        assert_eq!(format_money("GBP", Decimal::new(4999, 2)), "£49.99");
        assert_eq!(format_money("USD", Decimal::new(100, 0)), "$100.00");
        assert_eq!(format_money("XXX", Decimal::new(5, 0)), "5.00");
    }

    #[test]
    fn format_money_zero_has_decimals() {
        assert_eq!(format_money("GBP", Decimal::ZERO), "£0.00");
    }

    #[test]
    fn flatten_address_returns_empty_for_none() {
        assert_eq!(flatten_address(None), "");
    }

    #[test]
    fn flatten_address_joins_fields() {
        let addr = serde_json::json!({
            "line1": "1 Test St",
            "city": "Testville",
            "postcode": "T1 1ST",
            "country": "United Kingdom"
        });
        let out = flatten_address(Some(&addr));
        assert!(out.contains("1 Test St"));
        assert!(out.contains("United Kingdom"));
    }
}
