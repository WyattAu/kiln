//! Crawl-discovery: enumerate the source store's product URLs from its
//! live sitemap and cross-check them against the CSV import set. The
//! point: CSV exports routinely miss products (drafts, hidden
//! collections, export limits) and point at dead handles; migration
//! quality is measured against the live origin, not assumed.
//!
//! Sitemap handling is direct (robots.txt discovery + sitemap.xml
//! fallback, `<sitemapindex>` followed one level deep) rather than via
//! crawlkit-engine: that crate is not yet externally consumable as a
//! library — its breaker/throttle-kit deps are relative paths to
//! sibling checkouts that exist only in the estate CI sandbox
//! (upstream backlog: swap to the published registry crates).

use std::collections::BTreeSet;

use serde::Serialize;

use crate::ImportError;

/// Coverage report: origin sitemap vs CSV import set.
#[derive(Debug, Serialize)]
pub struct DiscoveryReport {
    /// Origin base URL as given (normalized, no trailing slash).
    pub origin: String,
    /// Sitemap documents discovered and fetched.
    pub sitemaps_fetched: usize,
    /// Product URLs found on the origin sitemap.
    pub origin_product_count: usize,
    /// Handles present in the CSV.
    pub csv_product_count: usize,
    /// On the origin but missing from the CSV (export gaps).
    pub missing_from_csv: Vec<String>,
    /// In the CSV but not on the origin (dead handles post-migration).
    pub missing_on_origin: Vec<String>,
}

/// Extract a product handle from a storefront URL.
///
/// Conventions covered: Shopify `/products/<handle>`, WooCommerce
/// `/product/<slug>`. Returns `None` for non-product URLs.
#[must_use]
pub fn product_handle_from_url(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let path = parsed.path().trim_end_matches('/');
    let handle = if let Some((_, rest)) = path.rsplit_once("/products/") {
        rest.split('/').next()?
    } else if let Some((_, rest)) = path.rsplit_once("/product/") {
        rest.split('/').next()?
    } else {
        return None;
    };
    let handle = handle.trim_end_matches(".html");
    if handle.is_empty() {
        None
    } else {
        Some(handle.to_string())
    }
}

/// Pull all `<loc>` values out of a sitemap document.
///
/// Handles `<urlset>` and `<sitemapindex>` alike (the caller decides
/// whether to recurse on index entries).
fn sitemap_locs(xml: &str) -> Vec<String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut in_loc = false;
    let mut locs = Vec::new();
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Start(e)) if e.name().as_ref() == b"loc" => {
                in_loc = true;
            }
            Ok(quick_xml::events::Event::Text(t)) if in_loc => {
                if let Ok(v) = t.unescape() {
                    locs.push(v.trim().to_string());
                }
                in_loc = false;
            }
            Ok(quick_xml::events::Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    locs
}

/// Fetch a URL as text (10s timeout, gzip; errors surfaced as `Crawl`).
// Discovery fetches ride fetch-kit (estate dogfood adoption
// 2026-11-24, =0.2.3): retries with backoff + optional breaker
// replace the bare reqwest client. crawlkit-engine stays declined on
// scope (see the 2026-11-21 note above).
async fn fetch_text(client: &fetch_kit::Client, url: &str) -> Result<String, ImportError> {
    client
        .get(url)
        .header("User-Agent", "ecom-import discovery (+https://wyattau.com)")
        .send()
        .await
        .map_err(|e| ImportError::Crawl(format!("GET {url}: {e}")))?
        .text()
        .await
        .map_err(|e| ImportError::Crawl(format!("read {url}: {e}")))
}

/// Crawl the origin's sitemap (robots.txt discovery + sitemap.xml
/// fallback, `<sitemapindex>` followed one level) and diff the product
/// handles against `csv_handles`.
///
/// # Errors
///
/// Propagates robots/sitemap fetch failures as [`ImportError::Crawl`].
pub async fn discover_products(
    origin_base: &str,
    csv_handles: &[String],
) -> Result<DiscoveryReport, ImportError> {
    let origin = origin_base.trim_end_matches('/').to_string();
    let client = fetch_kit::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .retries(2)
        .user_agent("ecom-import discovery (+https://wyattau.com)")
        .build();

    // Sitemap URLs: robots.txt `Sitemap:` lines first, then fallbacks.
    let robots_raw = fetch_text(&client, &format!("{origin}/robots.txt")).await;
    let mut sitemap_urls: Vec<String> = robots_raw
        .map(|body| {
            body.lines()
                .filter_map(|l| l.strip_prefix("Sitemap:"))
                .map(str::trim)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if sitemap_urls.is_empty() {
        sitemap_urls.push(format!("{origin}/sitemap.xml"));
    }

    // Fetch top-level sitemaps; recurse one level into index files.
    let mut locs = Vec::new();
    let mut fetched = 0usize;
    let mut index_children = Vec::new();
    for sitemap_url in &sitemap_urls {
        let xml = fetch_text(&client, sitemap_url).await?;
        fetched += 1;
        for loc in sitemap_locs(&xml) {
            if loc.ends_with(".xml") && xml.contains("<sitemapindex") {
                index_children.push(loc);
            } else {
                locs.push(loc);
            }
        }
    }
    for child in &index_children[..index_children.len().min(20)] {
        let xml = fetch_text(&client, child).await?;
        fetched += 1;
        locs.extend(sitemap_locs(&xml));
    }

    let origin_handles: BTreeSet<String> = locs
        .iter()
        .filter_map(|u| product_handle_from_url(u))
        .collect();
    let csv_set: BTreeSet<String> = csv_handles.iter().cloned().collect();

    let missing_from_csv: Vec<String> = origin_handles.difference(&csv_set).cloned().collect();
    let missing_on_origin: Vec<String> = csv_set.difference(&origin_handles).cloned().collect();

    Ok(DiscoveryReport {
        origin,
        sitemaps_fetched: fetched,
        origin_product_count: origin_handles.len(),
        csv_product_count: csv_set.len(),
        missing_from_csv,
        missing_on_origin,
    })
}

#[cfg(test)]
mod tests {
    use super::product_handle_from_url;

    #[test]
    fn shopify_product_url() {
        assert_eq!(
            product_handle_from_url("https://old.example/products/tea-cup?variant=2"),
            Some("tea-cup".into())
        );
    }

    #[test]
    fn woo_product_url() {
        assert_eq!(
            product_handle_from_url("https://old.example/product/wool-blanket/"),
            Some("wool-blanket".into())
        );
    }

    #[test]
    fn html_suffix_stripped() {
        assert_eq!(
            product_handle_from_url("https://old.example/product/mug.html"),
            Some("mug".into())
        );
    }

    #[test]
    fn non_product_urls_rejected() {
        assert_eq!(
            product_handle_from_url("https://old.example/collections/all"),
            None
        );
        assert_eq!(product_handle_from_url("not a url"), None);
    }

    #[test]
    fn collection_paths_do_not_leak() {
        assert_eq!(
            product_handle_from_url("https://old.example/products/handle/sub"),
            Some("handle".into())
        );
    }
}
