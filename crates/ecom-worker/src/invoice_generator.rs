//! Rust-native PDF invoice generator.
//!
//! Produces a branded, tax/VAT-compliant A4 PDF invoice from [`InvoiceData`]
//! using `printpdf` (no external binary or headless browser required).
//!
//! The layout is cursor-driven, starting at the top of the page and moving
//! downward. All monetary values use `rust_decimal::Decimal` — never `f64`.

use std::io::{BufWriter, Cursor};
use std::sync::Arc;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use printpdf::{
    BuiltinFont, Color, ImageTransform, Mm, PdfDocument, PdfLayerReference, Rect, Rgb,
    path::PaintMode,
};
use rust_decimal::Decimal;
use uuid::Uuid;

// ────────────────────────────────────────────────────────────────────
// Page geometry (A4 portrait)
// ────────────────────────────────────────────────────────────────────
//
// Supply-chain note (trivy, 2026-11-06): lopdf ^0.31 carries
// GHSA-6fj4-rcr3-r7rr (HIGH, parse-path stack overflow). Unreachable
// here: this generator only WRITES PDFs; no untrusted PDF parsing
// exists in the workspace. Accepted risk; tracked until printpdf
// ships on lopdf >= 0.42.
// `printpdf` works in `f32` internally, so all geometry and colour constants
// are `f32` to avoid pervasive casts at every drawing call.

/// A4 page width in millimetres.
const PAGE_W: f32 = 210.0;
/// A4 page height in millimetres.
const PAGE_H: f32 = 297.0;
/// Left/right page margin in millimetres.
const MARGIN: f32 = 15.0;
/// Usable content width.
const CONTENT_W: f32 = PAGE_W - MARGIN * 2.0; // 180mm
/// Logo height inside the header bar (width follows the image aspect ratio).
const LOGO_H_MM: f32 = 14.0;
/// Max embedded logo width in pixels. printpdf stores image data
/// uncompressed, so the full-res source (2436px) would bloat each PDF.
const MAX_LOGO_W: u32 = 600;

// Brand palette (matches the email template navy `#1a1a2e`).
const BRAND_R: f32 = 0.102;
const BRAND_G: f32 = 0.102;
const BRAND_B: f32 = 0.180;

const HEADER_GREY_R: f32 = 0.93;
const HEADER_GREY_G: f32 = 0.93;
const HEADER_GREY_B: f32 = 0.94;

const ZEBRA_R: f32 = 0.96;
const ZEBRA_G: f32 = 0.97;
const ZEBRA_B: f32 = 0.98;

const TEXT_R: f32 = 0.13;
const TEXT_G: f32 = 0.13;
const TEXT_B: f32 = 0.13;

const MUTED_R: f32 = 0.42;
const MUTED_G: f32 = 0.44;
const MUTED_B: f32 = 0.48;

// ────────────────────────────────────────────────────────────────────
// Data structures
// ────────────────────────────────────────────────────────────────────

/// A single line item on an invoice.
#[derive(Debug, Clone)]
pub struct InvoiceLineItem {
    /// Description of the good or service.
    pub description: String,
    /// Quantity supplied.
    pub quantity: i32,
    /// Price per unit (net of tax).
    pub unit_price: Decimal,
    /// Quantity × unit price (net of tax).
    pub line_total: Decimal,
    /// Per-line tax rate, e.g. `0.20` for 20% VAT.
    pub tax_rate: Decimal,
}

/// The complete payload required to render an invoice PDF and email.
#[derive(Debug, Clone)]
pub struct InvoiceData {
    /// Human-readable invoice id, e.g. `INV-202607-00042`.
    pub invoice_number: String,
    /// Date the invoice was issued.
    pub invoice_date: DateTime<Utc>,
    /// Date payment is due.
    pub due_date: DateTime<Utc>,

    // Seller (brand) information — sourced from config.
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

    // Buyer information — sourced from the order.
    /// Buyer full name.
    pub buyer_name: String,
    /// Buyer email.
    pub buyer_email: String,
    /// Raw shipping/billing address JSON from the order (rendered heuristically).
    pub buyer_address: Option<serde_json::Value>,

    // Order details.
    /// Order reference number.
    pub order_number: String,
    /// Order identifier.
    pub order_id: Uuid,
    /// Line items to bill.
    pub items: Vec<InvoiceLineItem>,
    /// Net-of-tax subtotal of all line items.
    pub subtotal: Decimal,
    /// Shipping cost (net of tax).
    pub shipping_cost: Decimal,
    /// Shipping-insurance fee (net of tax); zero when not opted in.
    pub insurance_fee: Decimal,
    /// Applied tax rate, e.g. `0.20` for 20% VAT. `0` for no tax.
    pub tax_rate: Decimal,
    /// Total tax payable.
    pub tax_amount: Decimal,
    /// Gross total payable (subtotal + shipping + insurance − discount + tax).
    pub total: Decimal,
    /// Promo discount (positive amount subtracted from the net total).
    pub discount_amount: Decimal,
    /// The promo code text, if one was applied.
    pub promo_code: Option<String>,
    /// ISO 4217 currency code, e.g. `GBP`.
    pub currency: String,
    /// Display name for the payment method, e.g. `Bitcoin`.
    pub payment_method: String,
    /// Current payment status, e.g. `paid`.
    pub payment_status: String,

    // Compliance text.
    /// Regulatory disclaimer.
    pub disclaimer: String,
    /// Terms-of-service URL.
    pub terms_url: String,
    /// PNG logo bytes rendered in the header (empty = text wordmark).
    /// `Arc<[u8]>` so assembling `InvoiceData` from `BrandInfo` (or cloning it)
    /// is a refcount bump instead of an ~80 KB byte copy.
    pub logo: Option<Arc<[u8]>>,
}

// ────────────────────────────────────────────────────────────────────
// Public entry point
// ────────────────────────────────────────────────────────────────────

/// Generate a branded, A4 PDF invoice from [`InvoiceData`].
///
/// # Errors
///
/// Returns an error if PDF construction or serialisation fails.
pub fn generate_invoice_pdf(data: &InvoiceData) -> Result<Vec<u8>> {
    let (doc, page1, layer1) = PdfDocument::new(
        format!("Invoice {}", data.invoice_number),
        Mm(PAGE_W),
        Mm(PAGE_H),
        "Base",
    );

    let regular = doc
        .add_builtin_font(BuiltinFont::Helvetica)
        .context("Failed to register Helvetica")?;
    let bold = doc
        .add_builtin_font(BuiltinFont::HelveticaBold)
        .context("Failed to register Helvetica-Bold")?;

    let layer = doc.get_page(page1).get_layer(layer1);
    let renderer = Renderer::new(&regular, &bold, &data.currency);

    let layout = Layout::new();
    layout.draw(&layer, data, &renderer);

    let buf = BufWriter::new(Cursor::new(Vec::with_capacity(8 * 1024)));
    let mut writer = buf;
    doc.save(&mut writer).context("Failed to serialise PDF")?;
    let inner = writer
        .into_inner()
        .map_err(|e| anyhow::anyhow!("Failed to flush PDF writer: {e}"))?;
    Ok(inner.into_inner())
}

// ────────────────────────────────────────────────────────────────────
// Rendering helpers
// ────────────────────────────────────────────────────────────────────

/// Vertical layout cursor. PDF coordinates grow upward from the bottom-left,
/// so we start near the top and decrement `y` as we place content downward.
struct Layout {
    y: f32,
}

impl Layout {
    fn new() -> Self {
        Self { y: PAGE_H - MARGIN }
    }

    #[allow(clippy::too_many_lines)]
    fn draw(self, layer: &PdfLayerReference, data: &InvoiceData, r: &Renderer<'_>) {
        let mut ly = self;

        // ── Brand header bar ───────────────────────────────────────────
        let header_h = 22.0;
        ly.y -= header_h;
        Renderer::fill_rect(
            layer, MARGIN, ly.y, CONTENT_W, header_h, BRAND_R, BRAND_G, BRAND_B,
        );

        // Brand mark (left) and "INVOICE" (right) inside the header. Prefer the
        // embedded logo; fall back to a text wordmark when no logo is supplied.
        let header_text_y = ly.y + header_h / 2.0 - 3.0;
        if !Renderer::render_logo(layer, data, ly.y, header_h) {
            r.text_white(layer, &data.seller_name, 18.0, MARGIN + 6.0, header_text_y);
        }
        let title = "INVOICE";
        let title_w = Renderer::text_width(title, 22.0, true);
        r.text_white(
            layer,
            title,
            22.0,
            MARGIN + CONTENT_W - 6.0 - title_w,
            header_text_y - 2.0,
        );

        ly.y -= 10.0;

        // ── Invoice meta (left) + dates (right) ───────────────────────
        let meta_top = ly.y;
        r.muted(layer, "Invoice No.", 9.0, MARGIN, meta_top);
        r.text(layer, &data.invoice_number, 11.0, MARGIN, meta_top - 5.0);

        r.muted(layer, "Order Ref.", 9.0, MARGIN, meta_top - 15.0);
        r.text(layer, &data.order_number, 11.0, MARGIN, meta_top - 20.0);

        // Right column: dates. A paid invoice has no outstanding balance, so
        // the "Due Date" line is omitted (payment is recorded further down).
        let right_x = MARGIN + CONTENT_W;
        let date_label = "Issue Date";
        let date_val = data.invoice_date.format("%d %b %Y").to_string();
        r.muted_right(layer, date_label, 9.0, right_x, meta_top);
        r.text_right(layer, &date_val, 11.0, right_x, meta_top - 5.0);

        let is_paid = matches!(
            data.payment_status.as_str(),
            "paid" | "shipped" | "delivered" | "completed"
        );
        if !is_paid {
            let due_label = "Due Date";
            let due_val = data.due_date.format("%d %b %Y").to_string();
            r.muted_right(layer, due_label, 9.0, right_x, meta_top - 15.0);
            r.text_right(layer, &due_val, 11.0, right_x, meta_top - 20.0);
        }

        ly.y = meta_top - 32.0;

        // ── Seller (From) and Buyer (Bill To) blocks ──────────────────
        let block_top = ly.y;
        let half = CONTENT_W / 2.0 - 4.0;

        // Seller (left half).
        r.muted(layer, "FROM", 9.0, MARGIN, block_top);
        let mut seller_lines = vec![data.seller_legal_name.clone()];
        if !data.seller_address.is_empty() {
            for line in data.seller_address.lines() {
                seller_lines.push(line.to_string());
            }
        }
        seller_lines.push(format!("Email: {}", data.seller_email));

        let mut seller_y = block_top - 6.0;
        for (i, line) in seller_lines.iter().enumerate() {
            if i == 0 {
                r.bold(layer, line, 10.0, MARGIN, seller_y);
            } else {
                r.text(layer, line, 9.5, MARGIN, seller_y);
            }
            seller_y -= 5.0;
        }

        // Buyer (right half).
        let buyer_x = MARGIN + half + 8.0;
        r.muted(layer, "BILL TO", 9.0, buyer_x, block_top);
        let mut buyer_lines = vec![data.buyer_name.clone()];
        if let Some(addr) = &data.buyer_address {
            for line in Renderer::flatten_address(addr) {
                buyer_lines.push(line);
            }
        }
        buyer_lines.push(data.buyer_email.clone());

        let mut buyer_y = block_top - 6.0;
        for (i, line) in buyer_lines.iter().enumerate() {
            if i == 0 {
                r.bold(layer, line, 10.0, buyer_x, buyer_y);
            } else {
                r.text(layer, line, 9.5, buyer_x, buyer_y);
            }
            buyer_y -= 5.0;
        }

        // Advance past the taller of the two blocks.
        let seller_bottom = seller_y;
        let buyer_bottom = buyer_y;
        ly.y = seller_bottom.min(buyer_bottom) - 8.0;

        // ── Line items table ──────────────────────────────────────────
        // Column x-edges (right edges for numeric columns). When tax is zero
        // the "Tax" column is hidden and "Unit Price" expands into its space.
        let show_tax = data.tax_rate > Decimal::ZERO;
        let col_desc_l = MARGIN;
        let col_qty_r = MARGIN + 108.0;
        let col_unit_r = if show_tax {
            MARGIN + 134.0
        } else {
            MARGIN + 156.0
        };
        let col_tax_r = MARGIN + 156.0;
        let col_total_r = MARGIN + CONTENT_W;

        let row_h = 7.0;
        let header_h = 8.0;

        // Header row background.
        ly.y -= header_h;
        Renderer::fill_rect(
            layer,
            MARGIN,
            ly.y,
            CONTENT_W,
            header_h,
            HEADER_GREY_R,
            HEADER_GREY_G,
            HEADER_GREY_B,
        );
        let hdr_text_y = ly.y + 2.5;
        r.muted(layer, "Description", 9.0, col_desc_l + 2.0, hdr_text_y);
        r.muted_right(layer, "Qty", 9.0, col_qty_r - 2.0, hdr_text_y);
        r.muted_right(layer, "Unit Price", 9.0, col_unit_r - 2.0, hdr_text_y);
        if show_tax {
            r.muted_right(
                layer,
                &format!("Tax ({}%)", Renderer::tax_pct(data.tax_rate)),
                9.0,
                col_tax_r - 2.0,
                hdr_text_y,
            );
        }
        r.muted_right(layer, "Amount", 9.0, col_total_r - 2.0, hdr_text_y);

        ly.y -= 0.5;

        // Item rows.
        for (i, item) in data.items.iter().enumerate() {
            // Page break: leave room for totals + footer.
            if ly.y < MARGIN + 60.0 {
                r.muted(
                    layer,
                    &format!("Page 1 of 1 — {}", data.invoice_number),
                    8.0,
                    MARGIN,
                    MARGIN / 2.0,
                );
                break;
            }

            ly.y -= row_h;

            // Zebra striping.
            if i % 2 == 1 {
                Renderer::fill_rect(
                    layer, MARGIN, ly.y, CONTENT_W, row_h, ZEBRA_R, ZEBRA_G, ZEBRA_B,
                );
            }

            let row_text_y = ly.y + 2.0;
            // Description (truncate if too long to fit the description column).
            let desc_cap = 56;
            let desc = if item.description.chars().count() > desc_cap {
                let mut s: String = item.description.chars().take(desc_cap - 1).collect();
                s.push('…');
                s
            } else {
                item.description.clone()
            };
            r.text(layer, &desc, 9.5, col_desc_l + 2.0, row_text_y);

            r.text_right(
                layer,
                &item.quantity.to_string(),
                9.5,
                col_qty_r - 2.0,
                row_text_y,
            );
            r.text_right(
                layer,
                &r.money(item.unit_price),
                9.5,
                col_unit_r - 2.0,
                row_text_y,
            );
            if show_tax {
                r.text_right(
                    layer,
                    &format!("{}%", Renderer::tax_pct(item.tax_rate)),
                    9.5,
                    col_tax_r - 2.0,
                    row_text_y,
                );
            }
            r.bold_right(
                layer,
                &r.money(item.line_total),
                9.5,
                col_total_r - 2.0,
                row_text_y,
            );
        }

        ly.y -= 4.0;

        // ── Totals block (right-aligned) ──────────────────────────────
        let totals_block_w = 70.0;
        let totals_l = MARGIN + CONTENT_W - totals_block_w;
        let label_x = totals_l;
        let value_x = MARGIN + CONTENT_W;

        let totals_rows = [
            ("Subtotal", r.money(data.subtotal), false),
            ("Shipping", r.money(data.shipping_cost), false),
        ];

        for (label, value, _is_bold) in totals_rows {
            ly.y -= 6.0;
            r.text(layer, label, 9.5, label_x, ly.y + 2.0);
            r.text_right(layer, &value, 9.5, value_x, ly.y + 2.0);
        }

        // Insurance line (only when opted in).
        if data.insurance_fee > Decimal::ZERO {
            ly.y -= 6.0;
            r.text(layer, "Insurance", 9.5, label_x, ly.y + 2.0);
            r.text_right(
                layer,
                &r.money(data.insurance_fee),
                9.5,
                value_x,
                ly.y + 2.0,
            );
        }

        // Discount line (only when a promo discount was applied).
        if data.discount_amount > Decimal::ZERO {
            ly.y -= 6.0;
            let label = data.promo_code.as_ref().map_or_else(
                || "Discount".to_string(),
                |code| format!("Discount ({code})"),
            );
            r.text(layer, &label, 9.5, label_x, ly.y + 2.0);
            r.text_right(
                layer,
                &format!("-{}", r.money(data.discount_amount)),
                9.5,
                value_x,
                ly.y + 2.0,
            );
        }

        // Tax line (only when there is a tax rate).
        if data.tax_rate > Decimal::ZERO {
            ly.y -= 6.0;
            let tax_label = format!(
                "{} @ {}%",
                Renderer::tax_display(),
                Renderer::tax_pct(data.tax_rate)
            );
            r.text(layer, &tax_label, 9.5, label_x, ly.y + 2.0);
            r.text_right(layer, &r.money(data.tax_amount), 9.5, value_x, ly.y + 2.0);
        }

        // Total due — emphasised.
        ly.y -= 2.0;
        let total_h = 10.0;
        ly.y -= total_h;
        Renderer::fill_rect(
            layer,
            totals_l - 4.0,
            ly.y,
            totals_block_w + 4.0,
            total_h,
            BRAND_R,
            BRAND_G,
            BRAND_B,
        );
        let total_label = if is_paid { "TOTAL PAID" } else { "TOTAL DUE" };
        r.text_white(layer, total_label, 10.0, totals_l, ly.y + 3.0);
        let total_str = r.money(data.total);
        let total_text_w = Renderer::text_width(&total_str, 11.0, true);
        // Match the 4mm left padding (label) by reserving 4mm on the right so
        // the total amount text never touches the navy box's right border.
        r.text_white(
            layer,
            &total_str,
            11.0,
            value_x - 4.0 - total_text_w,
            ly.y + 3.0,
        );

        ly.y -= 12.0;

        // ── Payment method + status ───────────────────────────────────
        r.muted(layer, "Payment", 9.0, MARGIN, ly.y);
        r.text(
            layer,
            &format!(
                "{} — {}",
                data.payment_method,
                Renderer::title_case(&data.payment_status)
            ),
            10.0,
            MARGIN,
            ly.y - 5.0,
        );

        let all_amounts = format!("All amounts in {}", data.currency);
        r.muted_right(layer, &all_amounts, 9.0, value_x, ly.y);
        r.muted_right(
            layer,
            "Thank you for your business",
            9.0,
            value_x,
            ly.y - 5.0,
        );

        // ── Footer: disclaimer + legal ────────────────────────────────
        let footer_top = MARGIN + 18.0;
        // Divider above footer.
        Renderer::fill_rect(
            layer,
            MARGIN,
            footer_top,
            CONTENT_W,
            0.3,
            HEADER_GREY_R,
            HEADER_GREY_G,
            HEADER_GREY_B,
        );

        let mut footer_y = footer_top - 6.0;
        if !data.disclaimer.is_empty() {
            for line in Renderer::wrap(&data.disclaimer, 110) {
                r.muted(layer, &line, 8.0, MARGIN, footer_y);
                footer_y -= 4.0;
            }
        }
        let terms_label = format!("Terms: {}", data.terms_url);
        r.muted(layer, &terms_label, 8.0, MARGIN, footer_y);

        // Page number footer.
        r.muted_right(layer, "Page 1 of 1", 8.0, MARGIN + CONTENT_W, MARGIN / 2.0);
        r.muted(layer, &data.invoice_number, 8.0, MARGIN, MARGIN / 2.0);
    }
}

/// Bundles the fonts and currency context so drawing helpers stay terse.
/// The active `PdfLayerReference` is passed into each helper because a layer
/// cannot be cheaply cloned into the struct and reused across save boundaries.
struct Renderer<'a> {
    regular: &'a printpdf::IndirectFontRef,
    bold: &'a printpdf::IndirectFontRef,
    currency: &'a str,
}

impl<'a> Renderer<'a> {
    const fn new(
        regular: &'a printpdf::IndirectFontRef,
        bold: &'a printpdf::IndirectFontRef,
        currency: &'a str,
    ) -> Self {
        Self {
            regular,
            bold,
            currency,
        }
    }

    /// Exact printed width (in mm) of `text` at the given font size.
    ///
    /// Uses the real Adobe AFM advance widths for the built-in Helvetica
    /// faces (printpdf selects `WinAnsiEncoding` for them). The previous
    /// "0.50 em per character" estimate systematically mis-aligned every
    /// right-anchored string: capital-heavy strings ("INVOICE", "TOTAL DUE")
    /// are much wider than estimated and crept into the header bar's right
    /// edge, while digit-heavy strings drifted the other way.
    ///
    /// Width is measured on the *sanitized* text, matching what is drawn.
    #[must_use]
    fn text_width(text: &str, font_size_pt: f32, bold: bool) -> f32 {
        let sanitized = sanitize(text);
        let units: f32 = sanitized.chars().map(|c| char_width_units(c, bold)).sum();
        // AFM units are 1/1000 em; pt → mm factor is 0.3528.
        units / 1000.0 * font_size_pt * 0.3528
    }

    /// Word-wrap `text` to roughly `max_chars` columns.
    fn wrap(text: &str, max_chars: usize) -> Vec<String> {
        text.split('\n')
            .flat_map(|line| {
                let mut out = Vec::new();
                let mut current = String::new();
                for word in line.split_whitespace() {
                    if current.is_empty() {
                        current = word.to_string();
                    } else if current.len() + 1 + word.len() > max_chars {
                        out.push(std::mem::take(&mut current));
                        current = word.to_string();
                    } else {
                        current.push(' ');
                        current.push_str(word);
                    }
                }
                if !current.is_empty() {
                    out.push(current);
                }
                if out.is_empty() {
                    out.push(String::new());
                }
                out
            })
            .collect()
    }

    /// Flatten a JSON address object into displayable lines.
    fn flatten_address(addr: &serde_json::Value) -> Vec<String> {
        let mut lines = Vec::new();
        for key in &[
            "line1", "line2", "company", "city", "region", "county", "postcode",
        ] {
            if let Some(v) = addr.get(key).and_then(serde_json::Value::as_str)
                && !v.is_empty()
            {
                lines.push(v.to_string());
            }
        }
        // Expand a stored ISO alpha-2 country code to its full name.
        if let Some(country) = addr.get("country").and_then(serde_json::Value::as_str) {
            let country = country.trim();
            if !country.is_empty() {
                let label =
                    if country.len() == 2 && country.chars().all(|c| c.is_ascii_alphabetic()) {
                        ecom_core::countries::country_name(country)
                    } else {
                        country.to_string()
                    };
                lines.push(label);
            }
        }
        lines
    }

    fn title_case(s: &str) -> String {
        s.chars()
            .next()
            .map(|c| c.to_uppercase().collect::<String>())
            .map_or_else(String::new, |first| {
                first + &s.chars().skip(1).collect::<String>()
            })
    }

    /// Format a `Decimal` as a money string with the configured currency symbol.
    ///
    /// Always renders two decimal places — `Decimal::from(0)` must print
    /// `£0.00`, not `£0` — `rust_decimal`'s `Display` keeps the value's
    /// stored scale, so a zero shipping cost stored with scale 0 printed
    /// as `0`.
    fn money(&self, amount: Decimal) -> String {
        format!("{}{}", self.currency_symbol(), format_two_dp(amount))
    }

    fn currency_symbol(&self) -> &'static str {
        match self.currency.to_uppercase().as_str() {
            "GBP" => "£",
            "EUR" => "€",
            "USD" => "$",
            _ => "",
        }
    }

    /// Display name for the configured tax regime.
    const fn tax_display() -> &'static str {
        // The PDF itself prints the rate next to the amount; a generic label
        // keeps the file region-agnostic.
        "Tax"
    }

    /// Render a `0.20` rate as `"20"` (whole percent) or `"12.5"` (fractional).
    fn tax_pct(rate: Decimal) -> String {
        let pct = rate * Decimal::from(100);
        // Drop trailing zeros for cleanliness.
        let s = pct.to_string();
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        }
    }

    // ── low-level drawing primitives ─────────────────────────────────

    /// Paint a filled rectangle. Associated (not `&self`) because it doesn't
    /// depend on the renderer's fonts or currency.
    #[allow(clippy::too_many_arguments)]
    fn fill_rect(
        layer: &PdfLayerReference,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        red: f32,
        green: f32,
        blue: f32,
    ) {
        layer.set_fill_color(Color::Rgb(Rgb::new(red, green, blue, None)));
        let rect = Rect::new(Mm(x), Mm(y), Mm(x + w), Mm(y + h)).with_mode(PaintMode::Fill);
        layer.add_rect(rect);
    }

    /// Render the embedded PNG logo into the header bar. Returns `true` on
    /// success; the caller falls back to the text wordmark on `false` (e.g.
    /// no logo bytes, or a decode failure — the header must never be blank).
    fn render_logo(
        layer: &PdfLayerReference,
        data: &InvoiceData,
        header_bottom: f32,
        header_h: f32,
    ) -> bool {
        let Some(bytes) = data.logo.as_deref() else {
            return false;
        };
        // Decode to a `DynamicImage` so we can downscale before embedding:
        // printpdf stores the image data uncompressed, so the full-resolution
        // source logo (2436x845) would bloat every PDF to ~8 MB.
        let Ok(reader) =
            printpdf::image_crate::io::Reader::new(Cursor::new(bytes)).with_guessed_format()
        else {
            return false;
        };
        let Ok(img) = reader.decode() else {
            return false;
        };
        // Flatten the transparent logo onto the navy header bar BEFORE
        // downscaling. Resizing straight-alpha RGBA with Lanczos bakes
        // black fringes into every soft edge (the `image` crate resizes
        // non-premultiplied), and the resulting soft-mask composites
        // inconsistently across PDF viewers. Compositing onto the actual
        // backdrop here — the same job the email template's `<img>` gets
        // from the mail client on its white background — leaves an opaque
        // image: clean edges in every viewer, and no SMask stream in the
        // file.
        let img = flatten_logo_on_navy(&img);
        // Cap the embedded width; the header logo renders ~14 mm tall
        // (~165 px at 300 dpi), so 600 px is already retina-sharp.
        let (w, h) = (img.width(), img.height());
        let img = if w > MAX_LOGO_W {
            let new_h =
                u32::try_from(u64::from(MAX_LOGO_W) * u64::from(h) / u64::from(w)).unwrap_or(h);
            img.resize(
                MAX_LOGO_W,
                new_h,
                printpdf::image_crate::imageops::FilterType::Lanczos3,
            )
        } else {
            img
        };
        let image = printpdf::Image::from_dynamic_image(&img);
        // Scale the image to `LOGO_H_MM` tall; width follows the aspect ratio.
        // printpdf maps 1px = 72/dpi pt (300 dpi by default), then applies
        // `scale_*`, so divide the target height by the natural height in pt.
        let logo_h_pt = Mm(LOGO_H_MM).into_pt().0;
        let natural_h_pt = image.image.height.into_pt(300.0).0;
        let scale = logo_h_pt / natural_h_pt.max(f32::EPSILON);
        image.add_to_layer(
            layer.clone(),
            ImageTransform {
                translate_x: Some(Mm(MARGIN + 6.0)),
                translate_y: Some(Mm(header_bottom + (header_h - LOGO_H_MM) / 2.0)),
                scale_x: Some(scale),
                scale_y: Some(scale),
                dpi: Some(300.0),
                ..Default::default()
            },
        );
        true
    }

    fn text(&self, layer: &PdfLayerReference, s: &str, size: f32, x: f32, y: f32) {
        layer.set_fill_color(Color::Rgb(Rgb::new(TEXT_R, TEXT_G, TEXT_B, None)));
        layer.use_text(sanitize(s), size, Mm(x), Mm(y), self.regular);
    }

    fn text_right(&self, layer: &PdfLayerReference, s: &str, size: f32, right_x: f32, y: f32) {
        let w = Self::text_width(s, size, false);
        self.text(layer, s, size, right_x - w, y);
    }

    fn bold(&self, layer: &PdfLayerReference, s: &str, size: f32, x: f32, y: f32) {
        layer.set_fill_color(Color::Rgb(Rgb::new(TEXT_R, TEXT_G, TEXT_B, None)));
        layer.use_text(sanitize(s), size, Mm(x), Mm(y), self.bold);
    }

    fn bold_right(&self, layer: &PdfLayerReference, s: &str, size: f32, right_x: f32, y: f32) {
        let w = Self::text_width(s, size, true);
        self.bold(layer, s, size, right_x - w, y);
    }

    fn muted(&self, layer: &PdfLayerReference, s: &str, size: f32, x: f32, y: f32) {
        layer.set_fill_color(Color::Rgb(Rgb::new(MUTED_R, MUTED_G, MUTED_B, None)));
        layer.use_text(sanitize(s), size, Mm(x), Mm(y), self.regular);
    }

    fn muted_right(&self, layer: &PdfLayerReference, s: &str, size: f32, right_x: f32, y: f32) {
        let w = Self::text_width(s, size, false);
        self.muted(layer, s, size, right_x - w, y);
    }

    fn text_white(&self, layer: &PdfLayerReference, s: &str, size: f32, x: f32, y: f32) {
        layer.set_fill_color(Color::Rgb(Rgb::new(1.0, 1.0, 1.0, None)));
        layer.use_text(sanitize(s), size, Mm(x), Mm(y), self.bold);
    }
}

/// Adobe AFM advance widths (units per 1000 em) for ASCII 32..=126, indexed
/// by `code - 32`. Values from the standard Helvetica/Helvetica-Bold AFM files
/// shipped with the PDF base-14 fonts — exactly what printpdf's built-in
/// fonts resolve to.
const HELVETICA_WIDTHS: [f32; 95] = [
    // space ! " # $ % & ' ( )
    278.0, 278.0, 355.0, 556.0, 556.0, 889.0, 667.0, 191.0, 333.0, 333.0, // * + , - . /
    389.0, 584.0, 278.0, 333.0, 278.0, 278.0, // 0-9
    556.0, 556.0, 556.0, 556.0, 556.0, 556.0, 556.0, 556.0, 556.0, 556.0,
    // : ; < = > ? @
    278.0, 278.0, 584.0, 584.0, 584.0, 556.0, 1015.0, // A-J
    667.0, 667.0, 722.0, 722.0, 667.0, 611.0, 778.0, 722.0, 278.0, 500.0, // K-T
    667.0, 556.0, 833.0, 722.0, 778.0, 667.0, 778.0, 722.0, 667.0, 611.0, // U-Z
    722.0, 667.0, 944.0, 667.0, 667.0, 611.0, // [ \ ] ^ _ `
    278.0, 278.0, 278.0, 469.0, 556.0, 333.0, // a-j
    556.0, 556.0, 500.0, 556.0, 556.0, 278.0, 556.0, 556.0, 222.0, 222.0, // k-t
    500.0, 222.0, 833.0, 556.0, 556.0, 556.0, 556.0, 333.0, 500.0, 278.0, // u-z
    556.0, 500.0, 722.0, 500.0, 500.0, 500.0, // { | } ~
    334.0, 260.0, 334.0, 584.0,
];

/// Same table for Helvetica-Bold.
const HELVETICA_BOLD_WIDTHS: [f32; 95] = [
    // space ! " # $ % & ' ( )
    278.0, 333.0, 474.0, 556.0, 556.0, 889.0, 722.0, 238.0, 333.0, 333.0, // * + , - . /
    389.0, 584.0, 278.0, 333.0, 278.0, 278.0, // 0-9
    556.0, 556.0, 556.0, 556.0, 556.0, 556.0, 556.0, 556.0, 556.0, 556.0,
    // : ; < = > ? @
    333.0, 333.0, 584.0, 584.0, 584.0, 611.0, 975.0, // A-J
    722.0, 722.0, 722.0, 722.0, 667.0, 611.0, 778.0, 722.0, 278.0, 556.0, // K-T
    722.0, 611.0, 833.0, 722.0, 778.0, 667.0, 778.0, 722.0, 667.0, 611.0, // U-Z
    722.0, 667.0, 944.0, 667.0, 667.0, 611.0, // [ \ ] ^ _ `
    333.0, 278.0, 333.0, 584.0, 556.0, 333.0, // a-j
    556.0, 611.0, 556.0, 611.0, 556.0, 333.0, 611.0, 611.0, 278.0, 278.0, // k-t
    556.0, 278.0, 889.0, 611.0, 611.0, 611.0, 611.0, 389.0, 556.0, 333.0, // u-z
    611.0, 556.0, 778.0, 556.0, 556.0, 500.0, // { | } ~
    389.0, 280.0, 389.0, 584.0,
];

/// Advance width in AFM units (1/1000 em) for one character.
///
/// ASCII 32..=126 uses the exact AFM table; everything else (accented Latin-1
/// letters, `£`, `€`, typographic punctuation after sanitisation) falls back
/// to the digit width 556 — the true AFM value for both currency symbols and
/// a sane neutral default for accented letters.
#[must_use]
fn char_width_units(c: char, bold: bool) -> f32 {
    let code = u32::from(c);
    if (32..=126).contains(&code) {
        let idx = usize::try_from(code - 32).unwrap_or(0);
        if bold {
            HELVETICA_BOLD_WIDTHS[idx]
        } else {
            HELVETICA_WIDTHS[idx]
        }
    } else {
        556.0
    }
}

/// Format a `Decimal` with exactly two decimal places regardless of its
/// stored scale.
///
/// `Decimal::from(0)` → `"0.00"`, `Decimal::new(5, 1)` → `"0.50"`.
/// `rust_decimal`'s `Display` keeps the value's own scale, so the naive
/// `format!("{:.2}", d)` could print unscaled values without decimals.
#[must_use]
pub fn format_two_dp(amount: Decimal) -> String {
    use rust_decimal::prelude::ToPrimitive;

    let rounded = amount.round_dp(2);
    let negative = rounded.is_sign_negative();
    let cents = (rounded.abs() * Decimal::from(100))
        .trunc()
        .to_u64()
        .unwrap_or_else(|| u64::try_from(rounded.abs().trunc()).unwrap_or(0));
    let whole = cents / 100;
    let frac = cents % 100;
    format!("{}{}.{frac:02}", if negative { "-" } else { "" }, whole)
}

/// Composite a transparent (RGBA) logo onto the navy header background,
/// returning an opaque RGB image.
///
/// The invoice logo is white-on-transparent. Embedding it as-is writes an
/// RGB plane + soft-mask to the PDF, and downscaling straight-alpha RGBA
/// with Lanczos bakes black fringes into every soft edge (the `image` crate
/// resizes non-premultiplied); viewers then composite the mask
/// inconsistently. Blending against the real backdrop here — the same job
/// the email template's `<img>` gets from the mail client on its white
/// background — removes the alpha entirely, so every viewer renders the
/// same clean edge and the PDF carries no `SMask` stream.
#[allow(clippy::cast_possible_truncation)] // blend output is provably ≤ 255
fn flatten_logo_on_navy(
    img: &printpdf::image_crate::DynamicImage,
) -> printpdf::image_crate::DynamicImage {
    use printpdf::image_crate::{Rgb, RgbImage};
    // Header bar background as 8-bit RGB (`#1a1a2e`, the BRAND_* floats
    // above rounded); the logo's transparent pixels melt into this colour.
    const BG: [u8; 3] = [26, 26, 46];
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let [red, green, blue, alpha] = px.0;
        // Integer "over" compositing with 255-scale alpha and rounding —
        // no floats, so the header colour and the blends are exact.
        let blend = |c: u8, bgc: u8| {
            ((u32::from(c) * u32::from(alpha) + u32::from(bgc) * u32::from(255 - alpha) + 127)
                / 255) as u8
        };
        out.put_pixel(
            x,
            y,
            Rgb([blend(red, BG[0]), blend(green, BG[1]), blend(blue, BG[2])]),
        );
    }
    printpdf::image_crate::DynamicImage::ImageRgb8(out)
}

/// Replace characters the built-in Helvetica font cannot render.
///
/// Built-in PDF fonts use WinAnsi/Latin-1 encoding, so:
/// - Latin-1 characters (`<= 0xFF`) are preserved (e.g. `é`, `£`, `€`).
/// - Common typographic glyphs outside Latin-1 (em/en dash, smart quotes,
///   ellipsis) are transliterated to ASCII equivalents.
/// - Any other character (`> 0xFF`) is replaced with `?`.
fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if (c as u32) <= 0xFF {
            out.push(c);
        } else {
            match c {
                // The euro sign is not Latin-1 but WinAnsiEncoding (what
                // printpdf selects for built-in fonts) encodes it at 0x80 —
                // dropping it used to render EUR amounts as "?12.00".
                '€' => out.push('€'),
                '—' | '–' => out.push('-'),
                '‘' | '’' => out.push('\''),
                '“' | '”' => out.push('"'),
                '…' => out.push_str("..."),
                _ => out.push('?'),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use rust_decimal::Decimal;

    fn sample_data() -> InvoiceData {
        InvoiceData {
            invoice_number: "INV-202607-00001".to_string(),
            invoice_date: Utc.with_ymd_and_hms(2026, 7, 2, 12, 0, 0).unwrap(),
            due_date: Utc.with_ymd_and_hms(2026, 7, 2, 12, 0, 0).unwrap(),
            seller_name: "KP E-Commerce".to_string(),
            seller_legal_name: "KP E-Commerce Ltd".to_string(),
            seller_email: "billing@kp-ecommerce.com".to_string(),
            seller_address: "1 Enterprise Way\nLondon\nE1 1AA".to_string(),
            seller_company_number: "12345678".to_string(),
            buyer_name: "Jane Doe".to_string(),
            buyer_email: "jane@example.com".to_string(),
            buyer_address: Some(serde_json::json!({
                "line1": "2 Testing Lane",
                "city": "Manchester",
                "postcode": "M1 1AA",
                "country": "United Kingdom"
            })),
            order_number: "KP-20260702-0001".to_string(),
            order_id: Uuid::new_v4(),
            items: vec![
                InvoiceLineItem {
                    description: "Widget Pro — 5mg vial".to_string(),
                    quantity: 2,
                    unit_price: Decimal::new(4999, 2),
                    line_total: Decimal::new(9998, 2),
                    tax_rate: Decimal::new(20, 2),
                },
                InvoiceLineItem {
                    description: "Shipping".to_string(),
                    quantity: 1,
                    unit_price: Decimal::new(499, 2),
                    line_total: Decimal::new(499, 2),
                    tax_rate: Decimal::new(20, 2),
                },
            ],
            subtotal: Decimal::new(9998, 2),
            shipping_cost: Decimal::new(499, 2),
            insurance_fee: Decimal::ZERO,
            tax_rate: Decimal::new(20, 2),
            tax_amount: Decimal::new(2099, 2),
            total: Decimal::new(12596, 2),
            currency: "GBP".to_string(),
            payment_method: "Bitcoin".to_string(),
            payment_status: "paid".to_string(),
            disclaimer: "This invoice is computer-generated. Goods are sold for research purposes only. E&OE.".to_string(),
            terms_url: "https://kp-ecommerce.com/terms".to_string(),
            discount_amount: Decimal::ZERO,
            promo_code: None,
            logo: None,
        }
    }

    #[test]
    fn generates_non_empty_pdf() {
        let data = sample_data();
        let bytes = generate_invoice_pdf(&data).expect("PDF generation should succeed");
        assert!(!bytes.is_empty(), "PDF bytes must not be empty");
        // PDF magic header.
        assert_eq!(&bytes[..5], b"%PDF-");
        // EOF marker somewhere in the trailing bytes.
        let tail = &bytes[bytes.len().saturating_sub(1024)..];
        assert!(
            tail.windows(5).any(|w| w == b"%%EOF"),
            "missing %%EOF marker"
        );
    }

    #[test]
    fn flatten_logo_on_navy_blends_soft_edges_onto_header() {
        use printpdf::image_crate::{Rgba, RgbaImage};
        let mut img = RgbaImage::new(3, 1);
        img.put_pixel(0, 0, Rgba([255, 255, 255, 255])); // opaque → unchanged
        img.put_pixel(1, 0, Rgba([255, 255, 255, 128])); // soft edge → blended
        img.put_pixel(2, 0, Rgba([255, 255, 255, 0])); // transparent → header navy
        let flat = flatten_logo_on_navy(&printpdf::image_crate::DynamicImage::ImageRgba8(img));
        let rgb = flat.to_rgb8();
        assert_eq!(rgb.get_pixel(0, 0).0, [255, 255, 255]);
        // 255·0.502 + 26·0.498 ≈ 141; blue: 255·0.502 + 46·0.498 ≈ 151.
        assert_eq!(rgb.get_pixel(1, 0).0, [141, 141, 151]);
        assert_eq!(rgb.get_pixel(2, 0).0, [26, 26, 46]);
        // No alpha channel survives — printpdf would write no SMask.
        assert_eq!(flat.color(), printpdf::image_crate::ColorType::Rgb8);
    }

    #[test]
    fn generates_pdf_with_embedded_logo() {
        use printpdf::image_crate::{DynamicImage, ImageFormat, Rgba, RgbaImage};
        use printpdf::lopdf::Object;
        let mut img = RgbaImage::new(40, 10);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = if x < 30 && y < 8 {
                Rgba([255, 255, 255, 255])
            } else {
                Rgba([0, 0, 0, 0])
            };
        }
        let mut png = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png)
            .expect("PNG encode");
        let mut data = sample_data();
        data.logo = Some(Arc::from(png));
        let bytes = generate_invoice_pdf(&data).expect("PDF generation should succeed");
        assert!(!bytes.is_empty(), "PDF bytes must not be empty");
        assert_eq!(&bytes[..5], b"%PDF-");
        // The logo must actually be embedded as an image XObject — a silent
        // failure here used to leave the branded header blank in production.
        // Parse the object structure rather than byte-scanning: printpdf may
        // compress object dictionaries into object streams.
        let doc = printpdf::lopdf::Document::load_mem(&bytes).expect("parse generated PDF");
        let image_count = doc
            .objects
            .values()
            .filter(|obj| {
                matches!(obj, Object::Stream(stream)
                    if matches!(stream.dict.get(b"Subtype").ok(), Some(Object::Name(name)) if name.as_slice() == b"Image"))
            })
            .count();
        assert!(
            image_count > 0,
            "embedded logo image XObject missing from PDF"
        );
    }

    #[test]
    fn text_width_uses_real_afm_metrics() {
        // "INVOICE" in Helvetica-Bold 22pt: AFM advance is 4114/1000 em
        // ≈ 31.93 mm — the old 0.5 em/char estimate said 27.15 mm, which
        // pushed the title into the header bar's right edge.
        let invoice = Renderer::text_width("INVOICE", 22.0, true);
        assert!((invoice - 31.93).abs() < 0.1, "INVOICE width {invoice}");

        // Digit-heavy date: Helvetica (regular) 11pt — AFM advance 5671/1000
        // em ≈ 22.01 mm (the old estimate said 21.35 mm).
        let date = Renderer::text_width("28 Aug 2026", 11.0, false);
        assert!((date - 22.01).abs() < 0.1, "date width {date}");

        // Money string in bold: "£159.98" ≈ 14.03 mm.
        let money = Renderer::text_width("£159.98", 11.0, true);
        assert!((money - 14.03).abs() < 0.1, "money width {money}");

        // Bold must be wider than regular for the same mixed-case string.
        assert!(
            Renderer::text_width("Paid", 11.0, true) > Renderer::text_width("Paid", 11.0, false)
        );
    }

    #[test]
    fn format_two_dp_always_renders_cents() {
        assert_eq!(format_two_dp(Decimal::ZERO), "0.00");
        assert_eq!(format_two_dp(Decimal::from(5)), "5.00");
        assert_eq!(format_two_dp(Decimal::new(5, 1)), "0.50");
        assert_eq!(format_two_dp(Decimal::new(15998, 2)), "159.98");
        assert_eq!(format_two_dp(Decimal::new(-1234, 2)), "-12.34");
    }

    #[test]
    fn sanitize_keeps_euro_sign() {
        assert_eq!(sanitize("€12.00"), "€12.00");
    }

    #[test]
    fn generates_with_discount_and_promo() {
        let mut data = sample_data();
        data.discount_amount = Decimal::new(500, 2);
        data.promo_code = Some("SAVE5".to_string());
        data.total = Decimal::new(7596, 2);
        let bytes = generate_invoice_pdf(&data).expect("PDF generation should succeed");
        assert!(!bytes.is_empty());
    }

    #[test]
    fn flatten_address_expands_iso_country_code() {
        let addr = serde_json::json!({
            "line1": "1 Test St",
            "city": "Manchester",
            "postcode": "M1 1AA",
            "country": "GB"
        });
        let lines = Renderer::flatten_address(&addr);
        assert!(lines.contains(&"United Kingdom".to_string()));
        assert!(!lines.contains(&"GB".to_string()));
    }

    #[test]
    fn flatten_address_keeps_full_country_name() {
        let addr = serde_json::json!({ "country": "United Kingdom" });
        let lines = Renderer::flatten_address(&addr);
        assert!(lines.contains(&"United Kingdom".to_string()));
    }

    #[test]
    fn flatten_address_includes_county() {
        let addr = serde_json::json!({
            "line1": "1 Test St",
            "county": "Greater Manchester",
            "postcode": "M1 1AA"
        });
        let lines = Renderer::flatten_address(&addr);
        assert!(lines.contains(&"Greater Manchester".to_string()));
    }

    #[test]
    fn generates_with_no_tax() {
        let mut data = sample_data();
        data.tax_rate = Decimal::ZERO;
        data.tax_amount = Decimal::ZERO;
        let bytes = generate_invoice_pdf(&data).expect("PDF generation should succeed");
        assert!(!bytes.is_empty());
    }

    #[test]
    fn generates_with_no_address() {
        let mut data = sample_data();
        data.buyer_address = None;
        let bytes = generate_invoice_pdf(&data).expect("PDF generation should succeed");
        assert!(!bytes.is_empty());
    }

    #[test]
    fn generates_with_many_items() {
        let mut data = sample_data();
        data.items = (0..30)
            .map(|i| InvoiceLineItem {
                description: format!("Item number {i}"),
                quantity: 1,
                unit_price: Decimal::new(100, 2),
                line_total: Decimal::new(100, 2),
                tax_rate: Decimal::new(20, 2),
            })
            .collect();
        data.subtotal = Decimal::new(3000, 0);
        data.total = Decimal::new(3600, 0);
        let bytes = generate_invoice_pdf(&data).expect("PDF generation should succeed");
        assert!(!bytes.is_empty());
    }

    #[test]
    fn sanitize_replaces_non_latin1() {
        // Latin-1 chars (<= 0xFF) are preserved, including accented letters.
        assert_eq!(sanitize("Hello"), "Hello");
        assert_eq!(sanitize("Café"), "Café");
        // CJK and other non-Latin-1 chars are replaced with '?'.
        assert_eq!(sanitize("日本語"), "???");
        // Common typographic glyphs are transliterated to ASCII.
        assert_eq!(sanitize("—–"), "--");
        assert_eq!(sanitize("“quotes”"), "\"quotes\"");
        assert_eq!(sanitize("ellipsis…"), "ellipsis...");
    }

    #[test]
    fn wrap_respects_limit() {
        let wrapped = Renderer::wrap("the quick brown fox jumps over the lazy dog", 10);
        assert!(wrapped.iter().all(|l| l.len() <= 10 || !l.contains(' ')));
        assert!(wrapped.len() > 1);
    }

    #[test]
    fn tax_pct_strips_trailing_zeros() {
        assert_eq!(Renderer::tax_pct(Decimal::new(20, 2)), "20");
        assert_eq!(Renderer::tax_pct(Decimal::new(125, 3)), "12.5");
        assert_eq!(Renderer::tax_pct(Decimal::ZERO), "0");
    }

    #[test]
    fn text_width_is_positive() {
        assert!(Renderer::text_width("hello", 12.0, false) > 0.0);
        assert!(Renderer::text_width("x", 10.0, true) > 0.0);
    }
}
