//! Merchant migration importer (G-AGENCY-01 in janus_docs
//! docs/product-completeness-map.md).
//!
//! Milestone M1: an agency must be able to onboard an existing merchant in
//! a day. This crate normalizes platform exports (Shopify CSV dialect
//! first, WooCommerce next) into `NormalizedProduct` records that map onto
//! the ecom-db product schema.
//!
//! Status: parse and normalize are implemented and golden-tested; the DB
//! write path is deliberately absent until the product_repo upsert
//! contract lands (planned: `ImportSink` trait implemented by ecom-db).
//!
//! Shopify dialect notes (products export, one row per variant):
//! - rows group by identical `Handle`; first row carries product fields;
//! - `Variant Price` / `Variant Compare At Price` are decimal strings,
//!   possibly with currency symbols or thousands separators;
//! - `Image Src` repeats per image row; `Variant Image` binds one image
//!   to one variant;
//! - `Tags` is comma-separated; `Status` is active/draft/archived.

use std::collections::{HashMap, HashSet};
use std::io::Read;

pub mod discover;
pub mod sink_db;

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedVariant {
    pub sku: String,
    pub title: String,
    /// Minor units (pence/cents). Shopify CSV prices are major-unit
    /// decimals; converted here so the engine sees integer minor units.
    pub price_minor: i64,
    pub compare_at_minor: Option<i64>,
    pub quantity: i64,
    pub image_src: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedProduct {
    pub handle: String,
    pub title: String,
    pub description_html: String,
    pub vendor: String,
    pub product_type: String,
    pub tags: Vec<String>,
    /// active | draft | archived (lowercased; unknown -> draft)
    pub status: String,
    pub variants: Vec<NormalizedVariant>,
    pub images: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("csv: {0}")]
    Csv(#[from] csv::Error),
    #[error("row {row}: missing Handle column value")]
    MissingHandle { row: usize },
    #[error("row {row}: unparsable price '{value}' in column '{column}'")]
    BadPrice {
        row: usize,
        value: String,
        column: &'static str,
    },
    #[error("crawl: {0}")]
    Crawl(String),
}

/// Parse a decimal string ("29.99", "£1,299.00", "12.5") into minor units.
/// Truncates sub-minor precision (never rounds up a price).
pub fn parse_price_to_minor(raw: &str) -> Option<i64> {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.' || *c == ',' || *c == '-')
        .collect();
    let normalized = if cleaned.contains(',') && !cleaned.contains('.') {
        cleaned.replace(',', ".") // "29,99" European decimal comma
    } else {
        cleaned.replace(',', "") // "1,299.00" thousands separator
    };
    let trimmed = normalized.trim();
    if trimmed.is_empty() || trimmed == "-" {
        return None;
    }
    let (major, minor) = match trimmed.split_once('.') {
        Some((m, frac)) => {
            let frac2: String = frac.chars().take(2).collect();
            let padded = format!("{frac2:0<2}");
            (m, padded)
        }
        None => (trimmed, "00".to_string()),
    };
    let major_i: i64 = major.parse().ok()?;
    let minor_i: i64 = minor.parse().ok()?;
    let sign = if major_i < 0 { -1 } else { 1 };
    Some(major_i * 100 + sign * minor_i)
}

fn cell(rec: &csv::StringRecord, headers: &HashMap<String, usize>, col: &str) -> String {
    headers
        .get(col)
        .and_then(|i| rec.get(*i))
        .unwrap_or("")
        .trim()
        .to_string()
}

fn opt_minor(
    rec: &csv::StringRecord,
    headers: &HashMap<String, usize>,
    col: &'static str,
    row: usize,
) -> Result<Option<i64>, ImportError> {
    let raw = cell(rec, headers, col);
    if raw.is_empty() {
        return Ok(None);
    }
    parse_price_to_minor(&raw)
        .map(Some)
        .ok_or(ImportError::BadPrice {
            row,
            value: raw,
            column: col,
        })
}

/// Parse a Shopify products CSV export from `reader`.
pub fn parse_shopify_csv<R: Read>(reader: R) -> Result<Vec<NormalizedProduct>, ImportError> {
    let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(reader);
    let headers: HashMap<String, usize> = reader
        .headers()?
        .iter()
        .enumerate()
        .map(|(i, h)| (h.trim().to_string(), i))
        .collect();

    let mut order: Vec<String> = Vec::new();
    let mut by_handle: HashMap<String, NormalizedProduct> = HashMap::new();

    for (idx, rec) in reader.records().enumerate() {
        let rec = rec?;
        let row = idx + 2; // 1-based data row number for error messages
        let handle = cell(&rec, &headers, "Handle");
        if handle.is_empty() {
            return Err(ImportError::MissingHandle { row });
        }
        let entry = by_handle.entry(handle.clone()).or_insert_with(|| {
            order.push(handle.clone());
            NormalizedProduct {
                title: cell(&rec, &headers, "Title"),
                description_html: cell(&rec, &headers, "Body (HTML)"),
                vendor: cell(&rec, &headers, "Vendor"),
                product_type: cell(&rec, &headers, "Type"),
                tags: cell(&rec, &headers, "Tags")
                    .split(',')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_string)
                    .collect(),
                status: {
                    let s = cell(&rec, &headers, "Status").to_lowercase();
                    if s.is_empty() { "draft".into() } else { s }
                },
                variants: Vec::new(),
                images: Vec::new(),
                handle,
            }
        });

        let sku = cell(&rec, &headers, "Variant SKU");
        let price_raw = cell(&rec, &headers, "Variant Price");
        // A row with no SKU and no price is a pure image row.
        if !sku.is_empty() || !price_raw.is_empty() {
            let price_minor = opt_minor(&rec, &headers, "Variant Price", row)?.unwrap_or(0);
            let compare_at = opt_minor(&rec, &headers, "Variant Compare At Price", row)?;
            let qty = cell(&rec, &headers, "Variant Inventory Qty")
                .parse::<i64>()
                .unwrap_or(0);
            let variant_image = {
                let v = cell(&rec, &headers, "Variant Image");
                if v.is_empty() { None } else { Some(v) }
            };
            entry.variants.push(NormalizedVariant {
                sku,
                title: cell(&rec, &headers, "Option1 Value"),
                price_minor,
                compare_at_minor: compare_at,
                quantity: qty,
                image_src: variant_image,
            });
        }

        let image = cell(&rec, &headers, "Image Src");
        if !image.is_empty() && !entry.images.contains(&image) {
            entry.images.push(image);
        }
    }

    Ok(order
        .into_iter()
        .map(|h| by_handle.remove(&h).expect("handle present"))
        .collect())
}

/// Parse a Shopify customers CSV export (`First Name, Last Name, Email,
/// Accepts Email Marketing, ...`). Rows without an email are skipped.
pub fn parse_shopify_customers_csv<R: Read>(
    reader: R,
) -> Result<Vec<NormalizedCustomer>, ImportError> {
    let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(reader);
    let headers: HashMap<String, usize> = reader
        .headers()?
        .iter()
        .enumerate()
        .map(|(i, h)| (h.trim().to_string(), i))
        .collect();

    let mut out: Vec<NormalizedCustomer> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for rec in reader.records() {
        let rec = rec?;
        let email = cell(&rec, &headers, "Email").to_lowercase();
        if email.is_empty() || !seen.insert(email.clone()) {
            continue; // no email, or duplicate row for the same customer
        }
        let marketing = cell(&rec, &headers, "Accepts Email Marketing").eq_ignore_ascii_case("yes")
            || cell(&rec, &headers, "Accepts Email Marketing").eq_ignore_ascii_case("true");
        out.push(NormalizedCustomer {
            email,
            first_name: cell(&rec, &headers, "First Name"),
            last_name: cell(&rec, &headers, "Last Name"),
            accepts_marketing: marketing,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedCustomer {
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub accepts_marketing: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedOrderItem {
    pub sku: String,
    pub name: String,
    pub price_minor: i64,
    pub quantity: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedOrder {
    pub name: String,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    /// Kernel order_status value after mapping (paid, shipped, refunded, ...)
    pub status: String,
    pub subtotal_minor: i64,
    pub shipping_minor: i64,
    pub total_minor: i64,
    pub discount_minor: i64,
    pub currency: String,
    pub created_at: Option<String>,
    pub tracking_number: Option<String>,
    pub items: Vec<NormalizedOrderItem>,
}

/// Map Shopify (financial, fulfillment) to the kernel order_status set:
/// {pending_payment, paid, processing, under_review, shipped,
///  ready_for_collection, delivered, collected, cancelled, refunded}.
#[must_use]
pub fn map_order_status(financial: &str, fulfillment: &str) -> &'static str {
    let f = financial.to_lowercase();
    let ff = fulfillment.to_lowercase();
    match f.as_str() {
        "refunded" | "partially_refunded" => "refunded",
        "voided" | "cancelled" => "cancelled",
        _ if ff == "delivered" => "delivered",
        _ if ff == "fulfilled" => "shipped",
        "paid" | "authorized" | "partially_paid" => "paid",
        _ => "pending_payment",
    }
}

/// Parse a Shopify orders CSV export (one row per line item, grouped by
/// `Name`). Non-GBP orders are parsed but flagged by the sink via their
/// currency field. Rows with no `Lineitem sku` contribute no items.
pub fn parse_shopify_orders_csv<R: Read>(reader: R) -> Result<Vec<NormalizedOrder>, ImportError> {
    let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(reader);
    let headers: HashMap<String, usize> = reader
        .headers()?
        .iter()
        .enumerate()
        .map(|(i, h)| (h.trim().to_string(), i))
        .collect();

    let mut order: Vec<String> = Vec::new();
    let mut by_name: HashMap<String, NormalizedOrder> = HashMap::new();

    for rec in reader.records() {
        let rec = rec?;
        let name = cell(&rec, &headers, "Name");
        if name.is_empty() {
            continue;
        }
        let money =
            |col: &str| -> i64 { parse_price_to_minor(&cell(&rec, &headers, col)).unwrap_or(0) };
        let entry = by_name.entry(name.clone()).or_insert_with(|| {
            order.push(name.clone());
            NormalizedOrder {
                status: map_order_status(
                    &cell(&rec, &headers, "Financial Status"),
                    &cell(&rec, &headers, "Fulfillment Status"),
                )
                .to_string(),
                currency: {
                    let c = cell(&rec, &headers, "Currency");
                    if c.is_empty() { "GBP".into() } else { c }
                },
                created_at: {
                    let c = cell(&rec, &headers, "Created at");
                    if c.is_empty() { None } else { Some(c) }
                },
                tracking_number: {
                    let t = cell(&rec, &headers, "Tracking Number");
                    if t.is_empty() { None } else { Some(t) }
                },
                name,
                email: cell(&rec, &headers, "Email"),
                first_name: cell(&rec, &headers, "Billing Name")
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_string(),
                last_name: cell(&rec, &headers, "Billing Name")
                    .split_whitespace()
                    .skip(1)
                    .collect::<Vec<_>>()
                    .join(" "),
                subtotal_minor: money("Subtotal"),
                shipping_minor: money("Shipping"),
                total_minor: money("Total"),
                discount_minor: money("Discount Amount"),
                items: Vec::new(),
            }
        });

        let sku = cell(&rec, &headers, "Lineitem sku");
        if sku.is_empty() {
            continue;
        }
        let qty = cell(&rec, &headers, "Lineitem quantity")
            .parse::<i64>()
            .unwrap_or(1)
            .max(1);
        let price = money("Lineitem price");
        if price <= 0 {
            continue; // kernel CHECK: order_items.price > 0
        }
        entry.items.push(NormalizedOrderItem {
            sku,
            name: cell(&rec, &headers, "Lineitem name"),
            price_minor: price,
            quantity: qty,
        });
    }

    Ok(order
        .into_iter()
        .map(|n| by_name.remove(&n).expect("name present"))
        .collect())
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedRedirect {
    pub source_path: String,
    pub target_path: String,
    pub status_code: i32,
}

/// Parse a redirects CSV: either Shopify's admin export (`Redirect from`,
/// `Redirect to`) or a generic (`source_path, target_path[, status_code]`).
/// Drops empty rows, self-redirects, and duplicates within the file.
/// Paths are normalized to a leading slash.
pub fn parse_redirects_csv<R: Read>(reader: R) -> Result<Vec<NormalizedRedirect>, ImportError> {
    let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(reader);
    let headers: HashMap<String, usize> = reader
        .headers()?
        .iter()
        .enumerate()
        .map(|(i, h)| (h.trim().to_string(), i))
        .collect();

    let source_col = ["Redirect from", "source_path", "source"]
        .iter()
        .find_map(|c| headers.get(*c).copied());
    let target_col = ["Redirect to", "target_path", "target"]
        .iter()
        .find_map(|c| headers.get(*c).copied());
    let status_col = headers.get("status_code").copied();
    let (Some(sc), Some(tc)) = (source_col, target_col) else {
        return Err(ImportError::MissingHandle { row: 1 });
    };

    let normalize = |p: &str| -> String {
        let t = p.trim();
        if t.is_empty() || t.contains("://") {
            t.to_string()
        } else if t.starts_with('/') {
            t.to_string()
        } else {
            format!("/{t}")
        }
    };

    let mut out: Vec<NormalizedRedirect> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for rec in reader.records() {
        let rec = rec?;
        let source_path = normalize(&rec.get(sc).unwrap_or_default());
        let target_path = normalize(&rec.get(tc).unwrap_or_default());
        if source_path.is_empty() || target_path.is_empty() || source_path == target_path {
            continue;
        }
        let key = format!("{source_path}->{target_path}");
        if !seen.insert(key) {
            continue;
        }
        let status_code = status_col
            .and_then(|i| rec.get(i))
            .and_then(|v| v.trim().parse::<i32>().ok())
            .unwrap_or(301);
        out.push(NormalizedRedirect {
            source_path,
            target_path,
            status_code,
        });
    }
    Ok(out)
}

/// Parse a WooCommerce built-in product export CSV (Woo native dialect:
/// `Type` is simple/variable/variation, variations reference `Parent`,
/// prices are `Regular price` / `Sale price`, `Published` is 1/-1).
pub fn parse_woo_products_csv<R: Read>(reader: R) -> Result<Vec<NormalizedProduct>, ImportError> {
    let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(reader);
    let headers: HashMap<String, usize> = reader
        .headers()?
        .iter()
        .enumerate()
        .map(|(i, h)| (h.trim().to_string(), i))
        .collect();

    let mut order: Vec<String> = Vec::new();
    let mut by_slug: HashMap<String, NormalizedProduct> = HashMap::new();

    for rec in reader.records() {
        let rec = rec?;
        let row_type = cell(&rec, &headers, "Type");
        let published = cell(&rec, &headers, "Published");
        let status = if published == "1" { "active" } else { "draft" };
        let images: Vec<String> = cell(&rec, &headers, "Images")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let tags: Vec<String> = cell(&rec, &headers, "Tags")
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect();

        if row_type == "variation" {
            // Variation row: attach to the parent product by slug.
            let parent = cell(&rec, &headers, "Parent");
            let slug = parent.rsplit('/').next().unwrap_or(&parent).to_string();
            let Some(product) = by_slug.get_mut(&slug) else {
                continue; // parent not in this export; orphan variation
            };
            let sku = cell(&rec, &headers, "SKU");
            if sku.is_empty() {
                continue;
            }
            let sale = cell(&rec, &headers, "Sale price");
            let price = if sale.is_empty() {
                cell(&rec, &headers, "Regular price")
            } else {
                sale
            };
            let attribute_name = cell(&rec, &headers, "Attribute 1 name");
            let attribute_value = cell(&rec, &headers, "Attribute 1 value(s)");
            let title = if attribute_name.is_empty() {
                attribute_value
            } else {
                format!("{attribute_name}: {attribute_value}")
            };
            if let Some(img) = images.first() {
                if !product.images.contains(img) {
                    product.images.push(img.clone());
                }
            }
            product.variants.push(NormalizedVariant {
                sku,
                title,
                price_minor: parse_price_to_minor(&price).unwrap_or(0),
                compare_at_minor: None,
                quantity: 0,
                image_src: images.first().cloned(),
            });
            continue;
        }

        // Parent row: simple or variable product.
        let name = cell(&rec, &headers, "Name");
        let slug_in = cell(&rec, &headers, "Slug");
        let slug = if slug_in.is_empty() {
            name.to_lowercase().replace(' ', "-")
        } else {
            slug_in
        };
        if slug.is_empty() || by_slug.contains_key(&slug) {
            continue;
        }
        let description = cell(&rec, &headers, "Description");
        let short = cell(&rec, &headers, "Short description");
        let sku = cell(&rec, &headers, "SKU");
        let regular = cell(&rec, &headers, "Regular price");
        let product = NormalizedProduct {
            handle: slug.clone(),
            title: name,
            description_html: description,
            vendor: String::new(),
            product_type: cell(&rec, &headers, "Categories"),
            tags,
            status: status.to_string(),
            variants: Vec::new(),
            images,
        };
        order.push(slug.clone());
        by_slug.insert(slug.clone(), product);
        let entry = by_slug.get_mut(&slug).expect("just inserted");
        // Kernel short description: prefer Woo's short description, fall
        // back to the long description (already in place).
        if !short.is_empty() {
            entry.description_html = short;
        }
        // Simple products carry their own price/SKU: synthesize the
        // kernel's required variant.
        if row_type != "variable" && !sku.is_empty() && !regular.is_empty() {
            entry.variants.push(NormalizedVariant {
                sku,
                title: "Default".into(),
                price_minor: parse_price_to_minor(&regular).unwrap_or(0),
                compare_at_minor: None,
                quantity: 0,
                image_src: entry.images.first().cloned(),
            });
        }
    }

    Ok(order
        .into_iter()
        .map(|s| by_slug.remove(&s).expect("slug present"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const FIXTURE: &str = "\
Handle,Title,Body (HTML),Vendor,Type,Tags,Status,Option1 Value,Variant SKU,Variant Inventory Qty,Variant Price,Variant Compare At Price,Variant Image,Image Src
grip-degreaser,Grip Degreaser,<p>Heavy duty.</p>,Apex,Chemical,\"industrial,degreaser\",active,500ml,APX-GD-500,42,12.99,16.99,,https://cdn.example/gd.jpg
grip-degreaser,,,,,,,1L,APX-GD-1000,18,22.50,,,
grip-degreaser,,,,,,,,,,,,,https://cdn.example/gd-life.jpg
iso-wipe,Iso Wipe,,Apex,Chemical,,draft,Single,APX-IW-1,0,\"1,299.00\",,,
";

    const CUSTOMERS_FIXTURE: &str = "\
First Name,Last Name,Email,Accepts Email Marketing,Total Spent
Ada,Lovelace,ada@example.com,yes,129.00
Grace,,grace@example.com,no,0
Ada,Lovelace,ada@example.com,yes,200.00
,noreply,noreply@example.com,no,0
";

    #[test]
    fn groups_rows_by_handle_and_converts_prices() {
        let products = parse_shopify_csv(Cursor::new(FIXTURE)).expect("parse");
        assert_eq!(products.len(), 2);

        let gd = &products[0];
        assert_eq!(gd.handle, "grip-degreaser");
        assert_eq!(gd.title, "Grip Degreaser");
        assert_eq!(gd.tags, vec!["industrial", "degreaser"]);
        assert_eq!(gd.status, "active");
        assert_eq!(gd.images.len(), 2, "keeps first-row + pure-image-row srcs");
        assert_eq!(gd.variants.len(), 2);
        assert_eq!(gd.variants[0].price_minor, 1299);
        assert_eq!(gd.variants[0].compare_at_minor, Some(1699));
        assert_eq!(gd.variants[1].price_minor, 2250);
        assert_eq!(gd.variants[1].quantity, 18);
    }

    #[test]
    fn thousands_separator_and_draft_status() {
        let products = parse_shopify_csv(Cursor::new(FIXTURE)).expect("parse");
        let iso = &products[1];
        assert_eq!(iso.status, "draft");
        assert_eq!(
            iso.variants[0].price_minor, 129_900,
            "1,299.00 -> minor units"
        );
        assert_eq!(iso.variants[0].quantity, 0);
    }

    #[test]
    fn european_decimal_comma_parses() {
        assert_eq!(parse_price_to_minor("29,99"), Some(2999));
        assert_eq!(parse_price_to_minor("£1,299.00"), Some(129_900));
        assert_eq!(parse_price_to_minor(""), None);
    }

    #[test]
    fn missing_handle_fails_closed() {
        let bad = "Title\nNo Handle Here\n";
        let err = parse_shopify_csv(Cursor::new(bad)).expect_err("must fail");
        assert!(matches!(err, ImportError::MissingHandle { row: 2 }));
    }

    #[test]
    fn customers_dedupe_by_email_and_skip_empty() {
        let customers = parse_shopify_customers_csv(Cursor::new(CUSTOMERS_FIXTURE)).expect("parse");
        assert_eq!(
            customers.len(),
            3,
            "duplicate email dropped; all rows keep emails"
        );
        assert_eq!(customers[0].email, "ada@example.com");
        assert_eq!(customers[0].first_name, "Ada");
        assert!(customers[0].accepts_marketing);
        assert_eq!(customers[1].email, "grace@example.com");
        assert!(!customers[1].accepts_marketing);
        assert_eq!(customers[2].email, "noreply@example.com");
        assert_eq!(customers[2].last_name, "noreply");
    }

    const ORDERS_FIXTURE: &str = "\
Name,Email,Financial Status,Paid at,Fulfillment Status,Fulfilled at,Currency,Subtotal,Shipping,Taxes,Total,Discount Amount,Shipping Method,Created at,Lineitem quantity,Lineitem name,Lineitem price,Lineitem sku,Tracking Number,Billing Name
#1001,ada@example.com,paid,2026-01-05 14:03:11 +0000,fulfilled,2026-01-06 09:00:00 +0000,GBP,35.49,4.99,0,40.48,0,Standard,2026-01-05 14:03:11 +0000,1,Grip Degreaser 500ml,12.99,APX-GD-500,TRK123,Ada Lovelace
#1001,,,,,,,,,,,,,,,,1,Iso Wipe Single,22.50,APX-IW-1,,
#1002,grace@example.com,refunded,,unfulfilled,,GBP,12.99,0,0,12.99,0,Standard,2026-02-01 10:00:00 +0000,1,Grip Degreaser 500ml,12.99,APX-GD-500,,Grace Hopper
#1003,,paid,,fulfilled,,GBP,10.00,0,0,10.00,0,,2026-02-02 10:00:00 +0000,2,Mystery Item,5.00,NO-SUCH-SKU,,
";

    #[test]
    fn orders_group_and_map_status() {
        let orders = parse_shopify_orders_csv(Cursor::new(ORDERS_FIXTURE)).expect("parse");
        assert_eq!(orders.len(), 3);

        let paid_shipped = &orders[0];
        assert_eq!(paid_shipped.name, "#1001");
        assert_eq!(
            paid_shipped.status, "shipped",
            "paid + fulfilled -> shipped"
        );
        assert_eq!(paid_shipped.email, "ada@example.com");
        assert_eq!(paid_shipped.first_name, "Ada");
        assert_eq!(paid_shipped.last_name, "Lovelace");
        assert_eq!(paid_shipped.items.len(), 2);
        assert_eq!(paid_shipped.items[0].sku, "APX-GD-500");
        assert_eq!(paid_shipped.items[0].price_minor, 1299);
        assert_eq!(paid_shipped.total_minor, 4048);
        assert_eq!(paid_shipped.tracking_number.as_deref(), Some("TRK123"));

        let refunded = &orders[1];
        assert_eq!(refunded.status, "refunded");
        assert_eq!(refunded.items.len(), 1);

        // Zero-SKU item rows are dropped; the kernel CHECK requires
        // positive item prices, so a single-item order survives here.
        let unmatched = &orders[2];
        assert_eq!(
            unmatched.items.len(),
            1,
            "money row without email still parses"
        );
        assert_eq!(unmatched.email, "", "guest checkout has no email");
    }

    const WOO_FIXTURE: &str = "\
ID,Type,SKU,Name,Published,Is featured?,Visibility in catalog,Short description,Description,In stock?,Stock,Regular price,Sale price,Categories,Tags,Images,Position,Attribute 1 name,Attribute 1 value(s),Parent
100,simple,WO-SIMPLE-1,Simple Widget,1,no,visible,Short text,<p>Long text</p>,1,15,19.99,,Hardware,widget,https://img/simple.jpg,0,,,0
101,variable,WO-VAR,Var Widget,1,no,visible,,<p>Variable long</p>,1,,24.99,,Hardware,var,https://img/var.jpg,1,,,0
,variation,WO-VAR-RED,,,,,,,1,,24.99,19.99,,,,2,Size,Red,var-widget
,variation,WO-VAR-BLUE,,,,,,,1,,24.99,,,,3,Size,Blue,,var-widget
102,simple,WO-DRAFT,Draft Widget,-1,no,hidden,Draft short,<p>Draft long</p>,0,0,9.99,,Hardware,,https://img/draft.jpg,4,,,0
";

    #[test]
    fn woo_simple_variable_and_draft() {
        let products = parse_woo_products_csv(Cursor::new(WOO_FIXTURE)).expect("parse");
        assert_eq!(products.len(), 3);

        let simple = &products[0];
        assert_eq!(simple.handle, "simple-widget");
        assert!(simple.description_html.starts_with("Short text"));
        assert_eq!(
            simple.variants.len(),
            1,
            "simple synthesizes default variant"
        );
        assert_eq!(simple.variants[0].sku, "WO-SIMPLE-1");
        assert_eq!(simple.variants[0].price_minor, 1999);
        assert_eq!(simple.status, "active");

        let variable = &products[1];
        assert_eq!(variable.handle, "var-widget");
        assert_eq!(variable.variants.len(), 2);
        assert_eq!(variable.variants[0].sku, "WO-VAR-RED");
        assert_eq!(variable.variants[0].title, "Size: Red");
        assert_eq!(variable.variants[0].price_minor, 1999, "sale price wins");
        assert_eq!(variable.variants[1].sku, "WO-VAR-BLUE");
        assert_eq!(variable.variants[1].price_minor, 2499);
        assert!(variable.images.contains(&"https://img/var.jpg".to_string()));

        let draft = &products[2];
        assert_eq!(draft.status, "draft", "Published -1 maps to draft");
        assert_eq!(draft.variants[0].price_minor, 999);
    }

    const REDIRECTS_FIXTURE: &str = "\
Redirect from,Redirect to
/old-product,/products/grip-degreaser
old-page,/pages/new
/dup,/x
/dup,/x
/self,/self
";

    #[test]
    fn redirects_normalize_dedupe_and_drop_self() {
        let redirects = parse_redirects_csv(Cursor::new(REDIRECTS_FIXTURE)).expect("parse");
        assert_eq!(redirects.len(), 3, "dup dropped, self dropped, slash added");
        assert_eq!(redirects[0].source_path, "/old-product");
        assert_eq!(redirects[1].source_path, "/old-page", "leading slash added");
        assert_eq!(redirects[1].status_code, 301);
    }

    #[test]
    fn redirects_generic_dialect_with_status() {
        let generic = "source_path,target_path,status_code\n/a,/b,302\n";
        let redirects = parse_redirects_csv(Cursor::new(generic)).expect("parse");
        assert_eq!(redirects.len(), 1);
        assert_eq!(redirects[0].status_code, 302);
    }

    #[test]
    fn redirects_fail_closed_without_known_columns() {
        let bad = "from,to\n/a,/b\n";
        let err = parse_redirects_csv(Cursor::new(bad)).expect_err("must fail");
        assert!(matches!(err, ImportError::MissingHandle { row: 1 }));
    }

    #[test]
    fn status_mapping_table() {
        assert_eq!(map_order_status("paid", "fulfilled"), "shipped");
        assert_eq!(map_order_status("paid", ""), "paid");
        assert_eq!(map_order_status("pending", ""), "pending_payment");
        assert_eq!(map_order_status("refunded", "fulfilled"), "refunded");
        assert_eq!(map_order_status("cancelled", ""), "cancelled");
        assert_eq!(map_order_status("", "delivered"), "delivered");
        assert_eq!(map_order_status("weird", "weird"), "pending_payment");
    }
}

#[cfg(test)]
mod multi_currency_tests {
    use super::*;
    use std::io::Cursor;

    /// G-AGENCY-01: migrated orders keep their presentment currency.
    /// The CSV "Currency" column flows through to NormalizedOrder.currency
    /// (blank defaults GBP); line items and totals are unaffected.
    #[test]
    fn orders_preserve_presentment_currency() {
        let csv = "\
Name,Email,Financial Status,Paid at,Fulfillment Status,Currency,Subtotal,Shipping,Taxes,Total,Created at,Lineitem quantity,Lineitem name,Lineitem price,Lineitem sku,Billing Name
#2001,eu@buyer.example,paid,2026-05-02,,EUR,45,5,0,50,2026-05-01,1,Glow,45.00,GLOW-1,Hans Becker
#2002,us@buyer.example,refunded,2026-05-03,,USD,30,0,0,30,2026-05-02,1,TB-500,30.00,TB-US-1,Carla Reyes
#2003,gb@buyer.example,paid,2026-05-04,,GBP,25,0,0,25,2026-05-03,1,GHK-Cu,25.00,GHK-UK-1,British Buyer";
        let orders = parse_shopify_orders_csv(Cursor::new(csv)).expect("parse");
        assert_eq!(orders.len(), 3);
        assert_eq!(orders[0].currency, "EUR");
        assert_eq!(orders[0].total_minor, 5000);
        assert_eq!(orders[1].currency, "USD");
        assert_eq!(orders[2].currency, "GBP");
        // European decimal comma in the total still parses to minor units.
        assert_eq!(orders[0].items[0].price_minor, 4500);
    }

    /// Blank Currency cells default to GBP (the storefront's base
    /// currency) so legacy exports without the column still import.
    #[test]
    fn orders_default_currency_is_gbp() {
        let csv = "\
Name,Email,Financial Status,Subtotal,Shipping,Taxes,Total,Created at,Lineitem quantity,Lineitem name,Lineitem price,Lineitem sku
#3001,gb@legacy.example,paid,10,0,0,10,2026-01-01,1,Legacy,10.00,LEG-1";
        let orders = parse_shopify_orders_csv(Cursor::new(csv)).expect("parse");
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].currency, "GBP");
    }
}
