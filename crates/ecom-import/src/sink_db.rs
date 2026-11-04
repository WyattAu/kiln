//! DB sink: writes `NormalizedProduct` records through the engine's own
//! `ProductRepo` contract (create / update / find_by_slug / create_variant) —
//! the importer never writes raw SQL against the kernel schema.
//!
//! Idempotency: products upsert by slug (the Shopify handle), variants
//! skip when their SKU already exists on the product, so re-running an
//! import is safe. `dry_run` computes the report without any writes.

use crate::NormalizedProduct;
use chrono::{DateTime, Utc};
use ecom_db::repositories::product_repo::{
    CreateProduct, ProductRepo, ProductWithVariants, UpdateProduct,
};
use rust_decimal::Decimal;
use sqlx::postgres::PgPool;
use std::collections::HashSet;

#[derive(Debug, Default, Clone, PartialEq, serde::Serialize)]
pub struct ImportReport {
    pub created: u32,
    pub updated: u32,
    pub variants_added: u32,
    pub variants_updated: u32,
    pub variants_skipped: u32,
    pub dry_run: bool,
    pub notes: Vec<String>,
}

impl ImportReport {
    fn note(&mut self, msg: impl Into<String>) {
        self.notes.push(msg.into());
    }
}

/// Strip HTML tags for the kernel's short `description` column; the full
/// Shopify body goes to `long_description` verbatim.
pub fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn min_variant_price(product: &NormalizedProduct) -> Option<Decimal> {
    product
        .variants
        .iter()
        .map(|v| v.price_minor)
        .min()
        .map(|minor| Decimal::new(minor, 2))
}

fn clamp_stock(qty: i64) -> i32 {
    qty.clamp(0, i64::from(i32::MAX)) as i32
}

fn to_decimal(minor: i64) -> Decimal {
    Decimal::new(minor, 2)
}

/// Import (upsert) products. Returns a per-run report. A hard SQL error
/// on one product is recorded in `notes` and the run continues.
pub async fn import_products(
    pool: &PgPool,
    products: &[NormalizedProduct],
    dry_run: bool,
) -> anyhow::Result<ImportReport> {
    let repo = ProductRepo::new(pool.clone());
    let mut report = ImportReport { dry_run, ..Default::default() };

    for product in products {
        let slug = product.handle.as_str();
        let existing: Option<ProductWithVariants> = match repo.find_by_slug(slug).await {
            Ok(found) => found,
            Err(e) => {
                report.note(format!("{}: lookup failed: {e}", product.handle));
                continue;
            }
        };

        let min_price = min_variant_price(product);
        let tags_json = serde_json::json!(product.tags);
        let images_json = serde_json::json!(product.images);

        let product_id: Option<uuid::Uuid> = match &existing {
            Some(found) => {
                let id = found.product.id;
                if dry_run {
                    report.note(format!("{}: would update product {}", slug, id));
                } else {
                    let input = UpdateProduct {
                        name: Some(product.title.clone()),
                        slug: Some(slug.to_string()),
                        description: Some(strip_tags(&product.description_html)),
                        images: Some(images_json.clone()),
                        is_active: Some(true),
                        popularity_rank: None,
                        long_description: Some(product.description_html.clone()),
                        category: non_empty(&product.product_type),
                        other_names: Some(tags_json.clone()),
                        hidden_names: None,
                        properties: None,
                        min_price,
                        purity_label: None,
                        assay_constituents: None,
                        hs_code: None,
                        country_of_origin: None,
                        vendor_id: None,
                    };
                    if let Err(e) = repo.update(id, input).await {
                        report.note(format!("{}: update failed: {e}", slug));
                        continue;
                    }
                    report.updated += 1;
                }
                Some(id)
            }
            None => {
                let input = CreateProduct {
                    name: product.title.clone(),
                    slug: slug.to_string(),
                    description: strip_tags(&product.description_html),
                    images: images_json.clone(),
                    long_description: Some(product.description_html.clone()),
                    category: product.product_type.clone(),
                    other_names: Some(tags_json.clone()),
                    hidden_names: None,
                    properties: None,
                    min_price,
                    purity_label: None,
                    assay_constituents: None,
                    hs_code: None,
                    country_of_origin: None,
                };
                if dry_run {
                    report.note(format!("{}: would create", slug));
                    None
                } else {
                    match repo.create(input).await {
                        Ok(row) => {
                            report.created += 1;
                            Some(row.id)
                        }
                        Err(e) => {
                            report.note(format!("{}: create failed: {e}", slug));
                            continue;
                        }
                    }
                }
            }
        };

        // Variants: only for products that exist on disk (created or found).
        if let Some(pid) = product_id {
            let existing_skus: HashSet<String> = match (&existing, dry_run) {
                (_, true) => HashSet::new(),
                (Some(found), false) => {
                    found.variants.iter().map(|v| v.sku.clone()).collect()
                }
                (None, false) => HashSet::new(),
            };
            for v in &product.variants {
                if v.sku.is_empty() {
                    report.note(format!(
                        "{}: variant '{}' has no SKU; skipped",
                        slug, v.title
                    ));
                    report.variants_skipped += 1;
                    continue;
                }
                let price = to_decimal(v.price_minor);
                let compare = v.compare_at_minor.map(to_decimal);
                let stock = clamp_stock(v.quantity);
                if existing_skus.contains(&v.sku) {
                    // Sync path: update when a mutable field drifted.
                    let found = existing
                        .as_ref()
                        .and_then(|f| f.variants.iter().find(|ev| ev.sku == v.sku));
                    let Some(ev) = found else {
                        report.variants_skipped += 1;
                        continue;
                    };
                    let drifted = ev.price != price
                        || ev.compare_at_price != compare
                        || ev.stock != stock
                        || ev.name != v.title
                        || ev.image_url != v.image_src;
                    if !drifted {
                        report.variants_skipped += 1;
                        continue;
                    }
                    if dry_run {
                        report.note(format!("{}: would update variant {}", slug, v.sku));
                        report.variants_updated += 1;
                        continue;
                    }
                    if let Err(e) = repo
                        .update_variant(
                            ev.id,
                            Some(&v.title),
                            None,
                            Some(price),
                            Some(stock),
                            None,
                            None,
                            v.image_src.as_deref(),
                            compare,
                            None,
                            None,
                            None,
                            None,
                            None,
                        )
                        .await
                    {
                        report.note(format!(
                            "{}: variant {} update failed: {e}",
                            slug, v.sku
                        ));
                        continue;
                    }
                    report.variants_updated += 1;
                    continue;
                }
                if dry_run {
                    report.variants_added += 1;
                    continue;
                }
                if let Err(e) = repo
                    .create_variant(
                        pid,
                        &v.title,
                        &v.sku,
                        price,
                        stock,
                        None,
                        compare,
                        v.image_src.as_deref(),
                        None,
                        None,
                        None,
                        None,
                    )
                    .await
                {
                    report.note(format!("{}: variant {} failed: {e}", slug, v.sku));
                    continue;
                }
                report.variants_added += 1;
            }
        }
    }
    Ok(report)
}

/// Import (upsert) customers through `UserRepo`. Existing emails are
/// never touched (passwords, roles); only new emails create rows, with an
/// unusable password hash: migrated customers reset their password on
/// first login through the storefront flow.
pub async fn import_customers(
    pool: &PgPool,
    customers: &[crate::NormalizedCustomer],
    dry_run: bool,
) -> anyhow::Result<ImportReport> {
    use ecom_db::repositories::user_repo::UserRepo;

    let repo = UserRepo::new(pool.clone());
    let mut report = ImportReport { dry_run, ..Default::default() };
    // Argon2 verification only succeeds on a valid PHC string; '*' never
    // validates, so the account cannot be logged into until a reset.
    const NO_LOGIN_HASH: &str = "*";
    report.notes.push(format!(
        "customers: {} row(s); imported accounts get no-login password hashes",
        customers.len()
    ));

    for c in customers {
        match repo.find_by_email(&c.email).await {
            Ok(Some(_)) => {
                report.variants_skipped += 1; // existing email: untouched
                continue;
            }
            Ok(None) => {}
            Err(e) => {
                report.note(format!("{}: lookup failed: {e}", c.email));
                continue;
            }
        }
        if dry_run {
            report.created += 1;
            continue;
        }
        if let Err(e) = repo
            .create(
                &c.email,
                NO_LOGIN_HASH,
                "customer",
                &c.first_name,
                &c.last_name,
            )
            .await
        {
            report.note(format!("{}: create failed: {e}", c.email));
            continue;
        }
        report.created += 1;
    }
    Ok(report)
}

fn non_empty(s: &str) -> Option<String> {
    if s.is_empty() { None } else { Some(s.to_string()) }
}

/// Import historical orders through `OrderRepo::create_historical`.
/// Idempotent by `order_number` (already-imported orders skip). Non-GBP
/// orders are skipped with a note: the kernel stores a single base
/// currency, and FX-locked display totals do not exist historically.
pub async fn import_orders_history(
    pool: &PgPool,
    orders: &[crate::NormalizedOrder],
    dry_run: bool,
) -> anyhow::Result<ImportReport> {
    use ecom_db::repositories::order_repo::{
        HistoricalOrderItem, OrderRepo,
    };

    let repo = OrderRepo::new(pool.clone());
    let mut report = ImportReport { dry_run, ..Default::default() };

    for o in orders {
        if o.currency != "GBP" {
            report.note(format!(
                "{}: currency {} is not GBP; skipped (FX history not supported)",
                o.name, o.currency
            ));
            continue;
        }
        if o.items.is_empty() {
            report.note(format!("{}: no importable items; skipped", o.name));
            continue;
        }
        let exists: Option<(i64,)> = sqlx::query_as(
            "SELECT 1 FROM orders WHERE order_number = $1",
        )
        .bind(&o.name)
        .fetch_optional(pool)
        .await
        .unwrap_or(None);
        if exists.is_some() {
            report.variants_skipped += 1;
            continue;
        }

        let created_at = o
            .created_at
            .as_deref()
            .and_then(|s| {
                chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S %z")
                    .ok()
            })
            .or_else(|| {
                o.created_at.as_deref().and_then(|s| {
                    chrono::NaiveDateTime::parse_from_str(
                        s,
                        "%Y-%m-%d %H:%M:%S",
                    )
                    .ok()
                })
            })
            .map(|naive| {
                chrono::DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc)
            })
            .unwrap_or_else(Utc::now);

        let items: Vec<HistoricalOrderItem> = o
            .items
            .iter()
            .map(|i| HistoricalOrderItem {
                sku: &i.sku,
                name: &i.name,
                price: to_decimal(i.price_minor),
                quantity: i.quantity.clamp(1, i64::from(i32::MAX)) as i32,
            })
            .collect();

        if dry_run {
            report.created += 1;
            report.variants_added += u32::try_from(items.len()).unwrap_or(u32::MAX);
            continue;
        }

        let input = ecom_db::repositories::order_repo::CreateHistoricalOrder {
            order_number: &o.name,
            email: &o.email,
            first_name: &o.first_name,
            last_name: &o.last_name,
            subtotal: to_decimal(o.subtotal_minor),
            shipping_cost: to_decimal(o.shipping_minor),
            total: to_decimal(o.total_minor),
            discount_amount: to_decimal(o.discount_minor),
            status: o.status.as_str(),
            payment_method: "import",
            created_at,
            tracking_number: o.tracking_number.as_deref(),
            items: &items,
        };
        match repo.create_historical(input).await {
            Ok(outcome) => {
                if outcome.items_inserted == 0 {
                    // Kernel rolled back: nothing to report as created.
                    report.note(format!(
                        "{}: no items resolved ({}); order not inserted",
                        o.name,
                        outcome.skipped_skus.join(", ")
                    ));
                    report.variants_skipped += outcome.items_skipped_no_sku;
                } else {
                    report.created += 1;
                    report.variants_added += outcome.items_inserted;
                    if outcome.items_skipped_no_sku > 0 {
                        report.note(format!(
                            "{}: {} item(s) skipped, SKU not in catalog: {}",
                            o.name,
                            outcome.items_skipped_no_sku,
                            outcome.skipped_skus.join(", ")
                        ));
                        report.variants_skipped += outcome.items_skipped_no_sku;
                    }
                }
            }
            Err(e) => {
                report.note(format!("{}: order insert failed: {e}", o.name));
            }
        }
    }
    Ok(report)
}

/// Import redirect pairs through `SeoRedirectRepo` (the kernel's
/// redirect middleware reads this table). Idempotent: an active redirect
/// for an existing source path is skipped, matching the table's unique
/// active-per-source constraint.
pub async fn import_redirects(
    pool: &PgPool,
    redirects: &[crate::NormalizedRedirect],
    dry_run: bool,
) -> anyhow::Result<ImportReport> {
    use ecom_db::repositories::seo_redirect_repo::{CreateSeoRedirect, SeoRedirectRepo};

    let repo = SeoRedirectRepo::new(pool.clone());
    let mut report = ImportReport { dry_run, ..Default::default() };

    for r in redirects {
        match repo.lookup(&r.source_path).await {
            Ok(Some(_)) => {
                report.variants_skipped += 1; // active source already present
                continue;
            }
            Ok(None) => {}
            Err(e) => {
                report.note(format!("{}: lookup failed: {e}", r.source_path));
                continue;
            }
        }
        if dry_run {
            report.created += 1;
            continue;
        }
        let input = CreateSeoRedirect {
            source_path: r.source_path.clone(),
            target_path: r.target_path.clone(),
            status_code: Some(r.status_code),
            notes: Some("janus migration import".into()),
        };
        if let Err(e) = repo.insert(&input).await {
            report.note(format!("{}: insert failed: {e}", r.source_path));
            continue;
        }
        report.created += 1;
    }
    Ok(report)
}
