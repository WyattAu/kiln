//! Static invoice-PDF preview (dev tool).
//!
//! Renders a sample branded invoice PDF with dummy data so the layout can be
//! inspected without a live order. Mirrors the email preview fixture from
//! `ecom-email::preview` (`build_invoice`) so the PDF and the email show the
//! same sample invoice.
//!
//! ```sh
//! cargo run -p ecom-worker --example invoice_pdf_preview -- [OUT.pdf] [LOGO.png]
//! ```
//!
//! - `OUT.pdf` defaults to `invoice-preview.pdf` (relative to CWD).
//! - `LOGO.png` is optional; pass the brand's white logo (e.g. the binary's
//!   `logo/logo_email_white.png`) to exercise the embedded-logo header path.
//!   Omit it to see the text-wordmark fallback.

use std::fs;

use chrono::Utc;
use ecom_worker::invoice_generator::{InvoiceData, InvoiceLineItem, generate_invoice_pdf};
use rust_decimal::Decimal;

fn dec(whole: i64, cents: i64) -> Decimal {
    Decimal::new(whole * 100 + cents, 2)
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let out_path = args.next().unwrap_or_else(|| "invoice-preview.pdf".into());
    let logo = args
        .next()
        .map(fs::read)
        .transpose()?
        .map(std::sync::Arc::from);

    let now = Utc::now();
    let data = InvoiceData {
        invoice_number: "INV-202608-0042".into(),
        invoice_date: now,
        due_date: now,
        seller_name: "Kingston Peptides".into(),
        seller_legal_name: "Kingston Peptides".into(),
        seller_email: "support@kingstonpeptides.com".into(),
        seller_address: "7 Commerce Way\nLondon\nEC2A 4AB\nUnited Kingdom".into(),
        seller_company_number: String::new(),
        buyer_name: "Jane Doe".into(),
        buyer_email: "jane.doe@example.com".into(),
        buyer_address: Some(serde_json::json!({
            "line1": "12 Rosewood Lane",
            "city": "Manchester",
            "postcode": "M1 2AB",
            "country": "GB"
        })),
        order_number: "KP-20260801-0042".into(),
        order_id: uuid::Uuid::nil(),
        items: vec![
            InvoiceLineItem {
                description: "TB-500 — 5mg vial".into(),
                quantity: 1,
                unit_price: dec(34, 99),
                line_total: dec(34, 99),
                tax_rate: Decimal::new(20, 2),
            },
            InvoiceLineItem {
                description: "BPC-157 — 5mg vial".into(),
                quantity: 2,
                unit_price: dec(29, 99),
                line_total: dec(59, 98),
                tax_rate: Decimal::new(20, 2),
            },
            InvoiceLineItem {
                description: "Bacteriostatic Water — 10mL".into(),
                quantity: 1,
                unit_price: dec(3, 0),
                line_total: dec(3, 0),
                tax_rate: Decimal::new(20, 2),
            },
        ],
        subtotal: dec(97, 97),
        // Zero-value line exercises the two-decimal money formatting.
        shipping_cost: Decimal::ZERO,
        insurance_fee: dec(2, 50),
        tax_rate: Decimal::new(20, 2),
        // net = 97.97 + 0.00 + 2.50 − 14.70 = 85.77; VAT 20% = 17.15.
        tax_amount: dec(17, 15),
        total: dec(102, 92),
        discount_amount: dec(14, 70),
        promo_code: Some("ABCDEFGH".into()),
        currency: "GBP".into(),
        payment_method: "Bank Transfer".into(),
        payment_status: "paid".into(),
        disclaimer: "For research use only. Not for human consumption.".into(),
        terms_url: "https://kingstonpeptides.com/terms".into(),
        logo,
    };

    let bytes = generate_invoice_pdf(&data)?;
    fs::write(&out_path, &bytes)?;
    eprintln!(
        "Wrote {} ({} bytes) — logo: {}",
        out_path,
        bytes.len(),
        if data.logo.is_some() {
            "embedded"
        } else {
            "not supplied (text wordmark fallback)"
        }
    );
    Ok(())
}
