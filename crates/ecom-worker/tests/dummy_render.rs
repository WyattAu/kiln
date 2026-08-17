//! Renders a representative branded invoice PDF using real Kingston Peptides
//! brand assets, for visual smoke-test verification of the PDF generator's
//! three fixes (Company No. removed, invoice number mirrors order number w/
//! prefix swap, total box right padding). Gated by `KP_DUMMY_INVOICE_LOGO=<png>`
//! so CI (without the asset) skips it. Writes to `INV_DUMMY_OUT` (defaults to
//! `/tmp/inv_dummy.pdf`).
//!
//! Invoke locally with:
//! `KP_DUMMY_INVOICE_LOGO=/path/to/logo_email_white.png \
//!  INV_DUMMY_OUT=../../../../../Downloads/INV-dummy-improved.pdf \
//!  cargo test -p ecom-worker --test dummy_render -- --ignored --nocapture`

use std::env;
use std::fs;
use std::path::Path;

use chrono::{TimeZone, Utc};
use rust_decimal::Decimal;
use uuid::Uuid;

use ecom_worker::invoice_generator::{generate_invoice_pdf, InvoiceData, InvoiceLineItem};

/// Builds a complete `InvoiceData` for the dummy render.
fn build_dummy_invoice(invoice_number: &str, logo: Option<Vec<u8>>) -> InvoiceData {
    let items = vec![
        InvoiceLineItem {
            description: "BPC-157 \u{2014} 5mg".to_string(),
            quantity: 1,
            unit_price: Decimal::new(2995, 2),
            line_total: Decimal::new(2995, 2),
            tax_rate: Decimal::ZERO,
        },
        InvoiceLineItem {
            description: "Reta \u{2014} 10mg".to_string(),
            quantity: 1,
            unit_price: Decimal::new(1500, 2),
            line_total: Decimal::new(1500, 2),
            tax_rate: Decimal::ZERO,
        },
        InvoiceLineItem {
            description: "Bacteriostatic Water \u{2014} 10mL".to_string(),
            quantity: 1,
            unit_price: Decimal::new(500, 2),
            line_total: Decimal::new(500, 2),
            tax_rate: Decimal::ZERO,
        },
    ];

    let now = Utc.with_ymd_and_hms(2026, 8, 17, 12, 0, 0).unwrap();
    InvoiceData {
        invoice_number: invoice_number.to_string(),
        invoice_date: now,
        due_date: now,
        seller_name: "Kingston Peptides".to_string(),
        seller_legal_name: "Kingston Trade Solutions Ltd".to_string(),
        seller_email: "info@kingstonpeptides.com".to_string(),
        seller_address: "124 City Road\nLondon\nEC1V 2NX".to_string(),
        // Company No. is populated in brand.toml but the Task 2 fix removed
        // its rendering; keeping the value here exercises the data side
        // while the visual assertion (no "Company No." in the PDF) is the
        // real check.
        seller_company_number: "17291602".to_string(),
        seller_vat_number: String::new(),
        buyer_name: "Alice Andersson".to_string(),
        buyer_email: "alice@example.com".to_string(),
        buyer_address: Some(serde_json::json!({
            "line1": "Storgatan 12",
            "city": "Stockholm",
            "postcode": "114 35",
            "country": "SE",
        })),
        order_number: "KP-20260812-0042".to_string(),
        order_id: Uuid::new_v4(),
        items,
        subtotal: Decimal::new(4995, 2),
        shipping_cost: Decimal::new(300, 2),
        insurance_fee: Decimal::ZERO,
        tax_rate: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        total: Decimal::new(4755, 2), // 49.95 + 3.00 − 5.40 discount (YASMINI)
        discount_amount: Decimal::new(540, 2),
        promo_code: Some("YASMINI".to_string()),
        currency: "GBP".to_string(),
        payment_method: "Pay by Bank (Fena)".to_string(),
        payment_status: "paid".to_string(),
        disclaimer: "Goods are sold strictly for research purposes only. \
                      Not for human consumption. E&OE."
            .to_string(),
        terms_url: "https://kingstonpeptides.com/en/terms".to_string(),
        logo,
    }
}

#[test]
#[ignore] // run explicitly: cargo test -p ecom-worker --test dummy_render -- --ignored --nocapture
fn render_kp_dummy_invoice_pdf() {
    // Skip when no logo is provided (CI). With the env var present, this
    // produces a representative PDF on local dev only.
    let logo_path = match env::var_os("KP_DUMMY_INVOICE_LOGO") {
        Some(v) => v,
        None => {
            eprintln!("KP_DUMMY_INVOICE_LOGO not set — skipping");
            return;
        }
    };
    let logo_bytes = fs::read(Path::new(&logo_path)).expect("read logo png");
    let out_path = env::var("INV_DUMMY_OUT")
        .unwrap_or_else(|_| "/tmp/inv_dummy.pdf".to_string());

    let invoice_number =
        ecom_db::repositories::order_repo::OrderRepo::invoice_number_for_order_number(
            "KP-20260812-0042",
        );

    // Defensive invariant: confirm the helper did its job.
    assert_eq!(invoice_number, "INV-20260812-0042");

    let data = build_dummy_invoice(&invoice_number, Some(logo_bytes));
    let pdf = generate_invoice_pdf(&data).expect("PDF gen");
    fs::write(&out_path, &pdf).expect("write pdf");
    eprintln!("wrote {} bytes to {}", pdf.len(), out_path);

    // Smoke-check: PDF magic + EOF marker so a half-written file surfaces
    // as a test failure rather than a silent garbage download.
    assert_eq!(&pdf[..5], b"%PDF-", "missing PDF magic");
    let tail = &pdf[pdf.len().saturating_sub(1024)..];
    assert!(
        tail.windows(5).any(|w| w == b"%%EOF"),
        "missing %%EOF marker"
    );
}
