//! Google Merchant Center product feed (`/api/v1/products/feed.xml`).
//!
//! Standard gpa/gpd XML: one `<item>` per active product variant. Prices are
//! GBP (settlement currency). `availability` maps from live batch stock.
//! Build a Merchant Center account pointing at this URL (scheduled fetch).

use std::fmt::Write as _;

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::state::AppState;

#[derive(sqlx::FromRow)]
struct FeedRow {
    title: String,
    slug: String,
    variant_name: String,
    #[sqlx(default)]
    description: Option<String>,
    price_cents: i64,
    #[sqlx(default)]
    image: Option<String>,
    #[sqlx(default)]
    sku: Option<String>,
    in_stock: bool,
}

/// `GET /api/v1/products/feed.xml`
#[allow(clippy::too_many_lines)]
pub async fn merchant_feed(State(state): State<AppState>) -> Result<Response, StatusCode> {
    let pool = state.pool();
    let rows = sqlx::query_as::<_, FeedRow>(
        r"SELECT p.name || ' ' || pv.name AS title,
                  p.slug, pv.name AS variant_name, p.description,
                  (pv.price * 100)::bigint AS price_cents,
                  COALESCE(
                    pv.image_url,
                    (p.display_image),
                    (p.images ->> 0)
                  ) AS image,
                  pv.sku,
                  COALESCE((SELECT SUM(b.remaining_quantity) > 0
                              FROM batches b
                             WHERE b.product_variant_id = pv.id
                               AND b.status = 'active'
                               AND b.deleted_at IS NULL), false) AS in_stock
             FROM products p
             JOIN product_variants pv ON pv.product_id = p.id
            WHERE p.is_active = true AND pv.is_active = true
            ORDER BY p.name, pv.name",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "merchant feed query failed");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;

    let base = state.config().public_base_url.trim_end_matches('/');
    let esc = |s: &str| -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };

    let mut xml = String::with_capacity(64 * 1024 + rows.len() * 512);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<rss version=\"2.0\" xmlns:g=\"http://base.google.com/ns/1.0\">\n");
    xml.push_str("<channel>\n");
    writeln!(
        xml,
        "<title>{} Product Feed</title>",
        esc(&state.brand_config().brand.name)
    )
    .ok();
    xml.push_str("<link>");
    xml.push_str(base);
    xml.push_str("</link>\n");
    writeln!(
        xml,
        "<description>{}</description>",
        esc(&state.brand_config().brand.tagline)
    )
    .ok();

    for r in &rows {
        let link = format!("{}/products/{}", base, r.slug);
        let image = r.image.as_deref().map(|img| {
            if img.starts_with("http") {
                img.to_string()
            } else {
                format!("{base}{img}")
            }
        });
        // id must be stable + unique per variant
        let id = r
            .sku
            .clone()
            .unwrap_or_else(|| format!("{}-{}", r.slug, r.variant_name));
        xml.push_str("<item>\n");
        let _ = writeln!(xml, "<g:id>{}</g:id>", esc(&id));
        let _ = writeln!(xml, "<g:title>{}</g:title>", esc(&r.title));
        if let Some(d) = &r.description {
            let short: String = d.chars().take(450).collect();
            let _ = writeln!(xml, "<g:description>{}</g:description>", esc(&short));
        }
        let _ = writeln!(xml, "<g:link>{}</g:link>", esc(&link));
        if let Some(img) = image {
            let _ = writeln!(xml, "<g:image_link>{}</g:image_link>", esc(&img));
        }
        let _ = writeln!(
            xml,
            "<g:price>{}.{} GBP</g:price>",
            r.price_cents / 100,
            r.price_cents % 100
        );
        let _ = writeln!(
            xml,
            "<g:availability>{}</g:availability>",
            if r.in_stock {
                "in stock"
            } else {
                "out of stock"
            }
        );
        writeln!(
            xml,
            "<g:brand>{}</g:brand>",
            esc(&state.brand_config().brand.name)
        )
        .ok();
        xml.push_str("<g:condition>new</g:condition>\n");
        xml.push_str("<g:google_product_category>Health &amp; Beauty &gt; Health Care &gt; Fitness &amp; Nutrition &gt; Vitamins &amp; Supplements</g:google_product_category>\n");
        if let Some(sku) = &r.sku {
            let _ = writeln!(xml, "<g:mpn>{}</g:mpn>", esc(sku));
        }
        xml.push_str("</item>\n");
    }
    xml.push_str("</channel>\n</rss>\n");

    Ok((
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        xml,
    )
        .into_response())
}
