use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::product_repo::{
    ProductListItem, ProductRow, ProductSummary, ProductWithVariants, SearchSuggestion, VariantRow,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::state::AppState;

const LIST_TTL: Duration = Duration::from_mins(1);
const PRODUCT_TTL: Duration = Duration::from_mins(5);

/// Build a `Cache-Control` + `Vary` header pair for the public listing
/// endpoints.
///
/// Anonymous listing responses are edge-cacheable for 60 s with a 30 s
/// `stale-while-revalidate` window — the Cloudflare Cache Rule for these
/// paths uses these values, so backend and edge stay in sync. If the
/// request carries an `Authorization` header (admin tooling, future
/// authenticated callers, future order-history prefetches), emit
/// `private, no-store` so a shared edge entry never serves authenticated
/// data to anonymous callers and vice versa.
fn listing_response_headers(request_headers: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    if request_headers.contains_key("authorization") {
        out.insert(
            HeaderName::from_static("cache-control"),
            HeaderValue::from_static("private, no-store, max-age=0"),
        );
    } else {
        out.insert(
            HeaderName::from_static("cache-control"),
            HeaderValue::from_static("public, max-age=15, s-maxage=60, stale-while-revalidate=30"),
        );
    }
    out.insert(
        HeaderName::from_static("vary"),
        HeaderValue::from_static("Authorization, Accept-Encoding"),
    );
    out
}

/// GET /api/v1/products - public product listing (slim payload + edge cacheable).
///
/// Returns [`ProductListItem`] rows (drops heavy text/JSON columns that the
/// homepage and catalog grids do not render — see
/// `crates/db/src/repositories/product_repo.rs::ProductListItem`). Cache
/// headers are emitted via `listing_response_headers`; a Cloudflare Cache
/// Rule for this path is the edge-cache of record (see
/// `docs/architecture/FRONTEND_AUDIT.md` for the deploy instructions).
/// Optional vendor filter for listing endpoints.
///
/// Kept SEPARATE from [`PaginationParams`] (rather than `#[serde(flatten)]`
/// into one struct) because flatten breaks `serde_urlencoded`'s numeric
/// parsing — `?per_page=50` 400s under a flattened `Option<u32>`.
/// Axum runs multiple `Query` extractors independently over the full
/// query string, so this composes cleanly.
#[derive(Debug, Deserialize, Default)]
pub struct VendorFilter {
    /// Vendor UUID — that vendor's catalog plus first-party items.
    pub vendor: Option<Uuid>,
}

#[utoipa::path(
    get,
    path = "/api/v1/products",
    tag = "products",
    params(
        ("page" = Option<u32>, Query, description = "1-based page number (default 1)"),
        ("per_page" = Option<u32>, Query, description = "Items per page, 1..=100 (default 20)"),
        ("vendor" = Option<String>, Query, description = "Vendor UUID — vendor catalog plus first-party items"),
    ),
    responses(
        (status = 200, description = "Active products with pagination metadata",
         body = ecom_core::PaginatedResponse<ecom_db::repositories::product_repo::ProductListItem>)
    )
)]
pub async fn list_products(
    State(state): State<AppState>,
    Query(params): Query<PaginationParams>,
    Query(vendor_filter): Query<VendorFilter>,
    request_headers: HeaderMap,
) -> Result<(HeaderMap, Json<PaginatedResponse<ProductListItem>>), CoreError> {
    let vendor = vendor_filter.vendor;
    let cache = state.cache();
    let cache_key = format!(
        "products:list:{}:{}:{}",
        params.page(),
        params.per_page(),
        vendor.map(|v| v.to_string()).unwrap_or_default()
    );
    let headers = listing_response_headers(&request_headers);

    if let Some((products, total)) = cache.get::<(Vec<ProductListItem>, u64)>(&cache_key).await {
        return Ok((
            headers,
            Json(PaginatedResponse::new(products, total, &params)),
        ));
    }

    let repo = state.product_repo().clone();
    // Thundering-herd guard: concurrent misses on the same page share
    // one database query (see `CacheLayer::dedup`).
    let page = i64::from(params.page());
    let per_page = i64::from(params.per_page());
    let (products, total) = match cache
        .dedup(&cache_key, async move {
            repo.list_active_summary_filtered(page, per_page, vendor)
                .await
        })
        .await
    {
        Ok(result) => result,
        Err(e) => {
            tracing::warn!(error = ?e, "list_products: DB query failed — trying stale cache");
            if let Some((products, total)) = cache
                .get_stale::<(Vec<ProductListItem>, u64)>(&cache_key)
                .await
            {
                tracing::warn!("list_products: serving stale cache as fallback");
                return Ok((
                    headers,
                    Json(PaginatedResponse::new(products, total, &params)),
                ));
            }
            return Err(CoreError::Internal(anyhow::anyhow!(e)));
        }
    };
    let total = total.cast_unsigned();

    cache.set(&cache_key, &(&products, total), LIST_TTL).await;

    Ok((
        headers,
        Json(PaginatedResponse::new(products, total, &params)),
    ))
}

// ── Future-merge note: /products/search + /products/suggest ──────────────
//
// The current split:
//
//   * `/products/search` (this handler) — full-text search driven by
//     `search_vector @@ to_tsquery('english', $1)` with all the side-options
//     (category, price range, sort, pagination). Designed for the dedicated
//     catalog page or full-search-after-Enter.
//   * `/products/suggest` (below) — autocomplete driven by `pg_trgm` similarity
//     with a 5-row limit. Designed for the hero search-bar dropdown.
//
// Both endpoints share:
//
//   * The same `name` + `description` + `category` + `other_names` +
//     `hidden_names` match surface (after migration
//     `1700000035_search_vector_other_names_and_hidden_names.sql` — see
//     `.specs/09_search_aliases/PLAN.md`).
//   * Cache TTL of 60 s on list endpoints and `products:popular` global key.
//
// Why two endpoints today:
//
//   * Different rate limits (autocomplete can fire every keystroke; full
//     search only fires on submit).
//   * Different `per_page` expectations (5 vs default 20).
//   * Different scoring — `ts_rank_cd` vs `GREATEST(similarity())`.
//
// Consolidation plan (deferred; see SPEC):
//
//   1. Add an `intent=autocomplete|full` discriminator to `/products/search`
//      and route both UI paths through it.
//   2. Drop `search_suggestions` and the `.route("/products/suggest", ...)`
//      line in `crates/api/src/routes/mod.rs`.
//   3. Delete the dead `fetchPopularProducts()` function in
//      `apps/web/src/lib/product-cache.ts`.
//   4. Update `Hero.tsx` (`apps/web/src/components/Hero.tsx`) to remove the
//      parallel `displayedSuggestions()` / `performFullSearch` split; render
//      from a single fetch state.
//
// What does NOT change in the merge:
//
//   * `crates/db/src/repositories/product_repo.rs::search_with_filters` keeps
//     its shape (already takes `intent`-like dispatch via `query.is_some()`).
//   * Cache TTLs (60 s list / 300 s detail).
//   * Rate-limit middleware (per-IP limits unchanged).
// ─────────────────────────────────────────────────────────────────────────────

/// GET /api/v1/products/search - full-text search with category, price range, and sort.
///
/// Supports query parameters: `q` (search term), `category`, `min_price`, `max_price`,
/// `sort` (`relevance`/`price_asc`/`price_desc`/`newest`/`name`), `page`, `per_page`.
/// The `q` parameter is optional; when omitted, all active products are returned
/// filtered by the other parameters.
pub async fn search_products(
    State(state): State<AppState>,
    Query(params): Query<SearchParams>,
    request_headers: HeaderMap,
) -> Result<(HeaderMap, Json<PaginatedResponse<ProductListItem>>), CoreError> {
    let page = i64::from(params.page.unwrap_or(1).max(1));
    let per_page = i64::from(params.per_page.unwrap_or(20).clamp(1, 100));

    let pagination = PaginationParams {
        page: Some(u32::try_from(page).unwrap_or(1)),
        per_page: Some(u32::try_from(per_page).unwrap_or(20)),
    };

    let cache = state.cache();
    let cache_key = format!(
        "products:search:{:?}:{page}:{per_page}:{:?}:{:?}:{:?}:{:?}",
        params.q, params.category, params.sort, params.min_price, params.max_price
    );
    let headers = listing_response_headers(&request_headers);

    if let Some((products, total)) = cache.get::<(Vec<ProductListItem>, u64)>(&cache_key).await {
        return Ok((
            headers,
            Json(PaginatedResponse::new(products, total, &pagination)),
        ));
    }

    let repo = state.product_repo().clone();
    // Thundering-herd guard (see `CacheLayer::dedup`). Borrowed filter
    // params are cloned so the coalesced future owns its inputs.
    let q = params.q.clone();
    let category = params.category.clone();
    let sort = params.sort.clone();
    let (products, total) = match cache
        .dedup(&cache_key, async move {
            repo.search_with_filters_summary(
                q.as_deref(),
                category.as_deref(),
                params.min_price,
                params.max_price,
                sort.as_deref(),
                page,
                per_page,
                params.vendor,
            )
            .await
        })
        .await
    {
        Ok(result) => result,
        Err(e) => {
            tracing::warn!(error = ?e, "search_products: DB query failed — trying stale cache");
            if let Some((products, total)) = cache
                .get_stale::<(Vec<ProductListItem>, u64)>(&cache_key)
                .await
            {
                tracing::warn!("search_products: serving stale cache as fallback");
                return Ok((
                    headers,
                    Json(PaginatedResponse::new(products, total, &pagination)),
                ));
            }
            return Err(CoreError::Internal(anyhow::anyhow!(e)));
        }
    };
    let total = total.cast_unsigned();

    cache.set(&cache_key, &(&products, total), LIST_TTL).await;

    Ok((
        headers,
        Json(PaginatedResponse::new(products, total, &pagination)),
    ))
}

#[derive(Debug, Deserialize)]
pub struct SuggestParams {
    pub q: Option<String>,
}

/// GET /api/v1/products/suggest - autocomplete suggestions using trigram similarity.
///
/// NOTE: See the merge-note block above `search_products` for the planned
/// consolidation of `/products/search` + `/products/suggest` into a single
/// endpoint. Until that lands, this handler is the autocomplete companion
/// to `search_products`.
///
/// Returns up to 5 product suggestions based on name similarity. Requires at
/// least 2 characters in the query. Results include category for filtering.
pub async fn search_suggestions(
    State(state): State<AppState>,
    Query(params): Query<SuggestParams>,
) -> Result<Json<ApiResponse<Vec<SearchSuggestion>>>, CoreError> {
    let query_str = params
        .q
        .ok_or_else(|| CoreError::BadRequest("Query parameter 'q' required".into()))?
        .trim()
        .to_string();

    if query_str.chars().count() < 2 {
        return Ok(Json(ApiResponse::ok(vec![])));
    }

    // No in-mem cache: at ~50 visits/day the cold-cache rate is dominant
    // and a DashMap wrapper adds complexity without yield. The DB pg_trgm
    // query is already fast (~5-20ms). Re-introduce caching when traffic
    // exceeds ~200 visits/day or the DB query path regresses.
    // See docs/PERFORMANCE_IMPLEMENTATION_REPORT_2026_07_20 §5.3 for the
    // audit rationale.

    let repo = state.product_repo();
    let suggestions = repo.search_suggest(&query_str, 5).await?;

    Ok(Json(ApiResponse::ok(suggestions)))
}

#[derive(Debug, Deserialize)]
pub struct SearchParams {
    pub q: Option<String>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
    pub category: Option<String>,
    pub sort: Option<String>,
    pub min_price: Option<f64>,
    pub max_price: Option<f64>,
    pub vendor: Option<Uuid>,
}

/// GET /api/v1/products/popular - top products by rank
pub async fn popular_products(
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<ProductRow>>>, CoreError> {
    let cache = state.cache();
    let cache_key = "products:popular";

    if let Some(products) = cache.get::<Vec<ProductRow>>(cache_key).await {
        return Ok(Json(ApiResponse::ok(products)));
    }

    let repo = state.product_repo().clone();
    // Thundering-herd guard (see `CacheLayer::dedup`).
    let products = match cache
        .dedup(cache_key, async move { repo.list_popular(20).await })
        .await
    {
        Ok(products) => products,
        Err(e) => {
            tracing::warn!(error = ?e, "popular_products: DB query failed — trying stale cache");
            if let Some(stale) = cache.get_stale::<Vec<ProductRow>>(cache_key).await {
                tracing::warn!("popular_products: serving stale cache as fallback");
                return Ok(Json(ApiResponse::ok(stale)));
            }
            return Err(CoreError::Internal(anyhow::anyhow!(e)));
        }
    };

    cache.set(cache_key, &products, LIST_TTL).await;

    Ok(Json(ApiResponse::ok(products)))
}

/// Resolve a historical product slug to its current slug for frontend 301 redirects.
pub async fn get_product_slug_redirect(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<ApiResponse<String>>, CoreError> {
    let repo = state.product_repo();
    let current_slug = repo
        .find_slug_redirect(&slug)
        .await?
        .ok_or_else(|| CoreError::NotFound("Product slug not found".into()))?;
    Ok(Json(ApiResponse::ok(current_slug)))
}

/// GET /api/v1/products/{slug} - product detail with variants
pub async fn get_product_by_slug(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<ApiResponse<ProductWithVariants>>, CoreError> {
    let cache = state.cache();
    let cache_key = format!("products:slug:{slug}");

    if let Some(result) = cache.get::<ProductWithVariants>(&cache_key).await {
        return Ok(Json(ApiResponse::ok(result)));
    }

    let repo = state.product_repo();
    let result = match repo.find_by_slug(&slug).await {
        Ok(Some(result)) => result,
        Ok(None) => {
            return Err(CoreError::NotFound("Product not found".into()));
        }
        Err(e) => {
            tracing::warn!(error = ?e, "get_product_by_slug: DB query failed — trying stale cache");
            if let Some(stale) = cache.get_stale::<ProductWithVariants>(&cache_key).await {
                tracing::warn!("get_product_by_slug: serving stale cache as fallback");
                return Ok(Json(ApiResponse::ok(stale)));
            }
            return Err(CoreError::Internal(anyhow::anyhow!(e)));
        }
    };

    cache.set(&cache_key, &result, PRODUCT_TTL).await;

    Ok(Json(ApiResponse::ok(result)))
}

/// GET /api/v1/products/{slug}/full - product detail with all variants and batches
///
/// OPTIMIZATION: Replaced N+1 query pattern (1 product query + 1 per variant for batches)
/// with a single JOIN query that fetches product, variants, and batches together.
/// Then assembles the nested structure in Rust.
#[allow(clippy::too_many_lines)]
pub async fn get_product_by_slug_full(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<ApiResponse<ProductFullResponse>>, CoreError> {
    // Cache product detail pages (5min TTL) to eliminate 1.4s TTFB
    let cache = state.cache();
    let cache_key = format!("products:full:{slug}");
    if let Some(cached) = cache.get::<serde_json::Value>(&cache_key).await
        && let Ok(response) = serde_json::from_value::<ProductFullResponse>(cached)
    {
        return Ok(Json(ApiResponse::ok(response)));
    }

    let repo = state.product_repo();
    let rows = repo.find_full_by_slug(&slug).await?;

    if rows.is_empty() {
        return Err(CoreError::NotFound("Product not found".into()));
    }

    let first = &rows[0];
    let product = ProductRow {
        vendor_id: None,
        id: first.product_id,
        name: first.product_name.clone(),
        slug: first.slug.clone(),
        description: first.description.clone(),
        images: first.images.clone(),
        is_active: first.product_is_active,
        popularity_rank: first.popularity_rank,
        created_at: first.product_created_at,
        updated_at: first.product_updated_at,
        long_description: first.long_description.clone(),
        category: first.category.clone(),
        other_names: first.other_names.clone(),
        hidden_names: first.hidden_names.clone(),
        properties: first.properties.clone(),
        min_price: first.min_price,
        purity_label: first.purity_label.clone(),
        assay_constituents: first.assay_constituents.clone(),
        hs_code: first.hs_code.clone(),
        country_of_origin: first.country_of_origin.clone(),
        display_image: first.display_image.clone(),
        display_price: first.display_price,
        compare_at_price: first.compare_at_price,
        masses: None,
    };

    let mut variants_map: std::collections::HashMap<Uuid, (VariantRow, Vec<BatchInfo>)> =
        std::collections::HashMap::new();

    for row in &rows {
        // LEFT JOIN: a variant-less product yields one row with NULL
        // variant columns — the product still resolves, just no variants.
        let Some(variant_id) = row.variant_id else {
            continue;
        };
        let variant = VariantRow {
            id: variant_id,
            product_id: row.product_id,
            name: row.variant_name.clone().unwrap_or_default(),
            sku: row.sku.clone().unwrap_or_default(),
            price: row.price.unwrap_or_default(),
            compare_at_price: row.compare_at_price,
            stock: row.stock.unwrap_or_default(),
            is_active: row.variant_is_active.unwrap_or(true),
            created_at: row.variant_created_at.unwrap_or_else(chrono::Utc::now),
            updated_at: row.variant_updated_at.unwrap_or_else(chrono::Utc::now),
            mass: row.mass,
            image_url: row.image_url.clone(),
            is_vegetarian: None,
            is_vegan: None,
            is_halal: None,
            is_gluten_free: None,
            allergens: None,
        };

        let entry = variants_map
            .entry(variant_id)
            .or_insert_with(|| (variant, Vec::new()));

        if let (
            Some(batch_id),
            Some(batch_number),
            Some(quantity),
            Some(remaining_quantity),
            Some(cost_price),
            Some(batch_status),
        ) = (
            row.batch_id,
            &row.batch_number,
            row.quantity,
            row.remaining_quantity,
            row.cost_price,
            &row.batch_status,
        ) {
            entry.1.push(BatchInfo {
                id: batch_id,
                batch_number: batch_number.clone(),
                quantity,
                remaining_quantity,
                cost_price,
                manufacturing_date: row.manufacturing_date,
                expiry_date: row.expiry_date,
                status: batch_status.clone(),
                lot_number: row.lot_number.clone(),
                purity: row.purity,
                purity_coa_url: row.purity_coa_url.clone(),
                heavy_metals_coa_url: row.heavy_metals_coa_url.clone(),
                endotoxin_coa_url: row.endotoxin_coa_url.clone(),
                constituent_label: row.constituent_label.clone(),
                constituents: row.constituents.clone(),
            });
        }
    }

    // COA fallback: if a batch lacks COA URLs, inherit from the most recent
    // batch of the same variant that had them. This ensures customers always
    // see a COA for every batch, maintaining trust without the cost of
    // purchasing a new COA per batch.
    let batch_repo = state.batch_repo();
    let mut variants_with_batches = Vec::with_capacity(variants_map.len());

    for (variant, mut batches) in variants_map.into_values() {
        if let Ok(Some(fallback)) = batch_repo.get_latest_coa_for_variant(variant.id).await {
            for batch in &mut batches {
                if batch.purity_coa_url.is_none() {
                    batch.purity_coa_url.clone_from(&fallback.purity_coa_url);
                }
                if batch.heavy_metals_coa_url.is_none() {
                    batch
                        .heavy_metals_coa_url
                        .clone_from(&fallback.heavy_metals_coa_url);
                }
                if batch.endotoxin_coa_url.is_none() {
                    batch
                        .endotoxin_coa_url
                        .clone_from(&fallback.endotoxin_coa_url);
                }
            }
        }
        variants_with_batches.push(VariantWithBatches { variant, batches });
    }

    let response = ProductFullResponse {
        product,
        variants: variants_with_batches,
    };

    // Cache as JSON value for 5 minutes
    if let Ok(json) = serde_json::to_value(&response) {
        cache.set(&cache_key, &json, PRODUCT_TTL).await;
    }

    Ok(Json(ApiResponse::ok(response)))
}

/// GET /api/v1/products/{slug}/related — co-purchase recommendations.
///
/// Resolves the slug to its primary variant (lowest-mass active variant),
/// then queries the `mv_product_co_purchases` materialized view. Returns up
/// to `limit` product summaries (default 8). The materialized view is
/// refreshed daily by the data-retention worker.
pub async fn related_products(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(params): Query<RelatedParams>,
) -> Result<Json<ApiResponse<Vec<ProductSummary>>>, CoreError> {
    let limit = i64::from(params.limit.unwrap_or(8).clamp(1, 24));
    let cache = state.cache();
    let cache_key = format!("products:related:{slug}:{limit}");

    if let Some(cached) = cache.get::<Vec<ProductSummary>>(&cache_key).await {
        return Ok(Json(ApiResponse::ok(cached)));
    }

    let repo = state.product_repo();
    let product = repo
        .find_by_slug(&slug)
        .await?
        .ok_or_else(|| CoreError::NotFound("Product not found".into()))?;

    // Co-purchases are tracked at the variant level. Use the lowest-mass
    // active variant as the representative variant. Falls back gracefully
    // (empty list) when the product has no active variants or the
    // materialized view has no co-purchase data yet.
    let variant_id = product.variants.iter().min_by_key(|v| v.mass);
    let summaries = match variant_id {
        Some(v) => repo
            .get_related_variants(v.id, limit)
            .await
            .unwrap_or_default(),
        None => Vec::new(),
    };

    cache.set(&cache_key, &summaries, LIST_TTL).await;
    Ok(Json(ApiResponse::ok(summaries)))
}

/// GET /api/v1/products/{slug}/similar — same-category products.
pub async fn similar_products(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(params): Query<RelatedParams>,
) -> Result<Json<ApiResponse<Vec<ProductSummary>>>, CoreError> {
    let limit = i64::from(params.limit.unwrap_or(8).clamp(1, 24));
    let cache = state.cache();
    let cache_key = format!("products:similar:{slug}:{limit}");

    if let Some(cached) = cache.get::<Vec<ProductSummary>>(&cache_key).await {
        return Ok(Json(ApiResponse::ok(cached)));
    }

    let repo = state.product_repo();
    let product = repo
        .find_by_slug(&slug)
        .await?
        .ok_or_else(|| CoreError::NotFound("Product not found".into()))?;

    let summaries = repo
        .get_popular_by_category(&product.product.category, limit + 1)
        .await
        .unwrap_or_default()
        .into_iter()
        // Exclude the product itself.
        .filter(|s| s.id != product.product.id)
        .take(usize::try_from(limit).unwrap_or(8))
        .collect::<Vec<_>>();

    cache.set(&cache_key, &summaries, LIST_TTL).await;
    Ok(Json(ApiResponse::ok(summaries)))
}

#[derive(Debug, Deserialize)]
pub struct RelatedParams {
    pub limit: Option<u32>,
}

/// GET /api/v1/config - public configuration (shipping, currencies)
pub async fn get_config() -> Json<ApiResponse<serde_json::Value>> {
    Json(ApiResponse::ok(serde_json::json!({
        "shipping": {
            "uk_standard": 4.99,
            "uk_express": 7.99,
            "free_threshold": 50.00,
            "currency": "GBP"
        },
        "currencies": ["GBP", "BTC", "ETH", "USDT", "USDC", "LBTC", "LUSDT", "EURC", "TBTC"],
        "crypto_coins": [
            {"id": "btc", "label": "Bitcoin", "confirmations": 3},
            {"id": "eth", "label": "Ethereum", "confirmations": 12},
            {"id": "usdt", "label": "Tether (ERC-20)", "confirmations": 12},
            {"id": "usdc", "label": "USD Coin (ERC-20)", "confirmations": 12},
            {"id": "lbtc", "label": "Liquid Bitcoin", "confirmations": 3},
            {"id": "lusdt", "label": "Liquid Tether", "confirmations": 3},
            {"id": "eurc", "label": "Euro Coin (ERC-20)", "confirmations": 12},
            {"id": "tbtc", "label": "Threshold Bitcoin (ERC-20)", "confirmations": 12}
        ],
        "payment_methods": [
            {"id": "crypto", "label": "Cryptocurrency"},
            {"id": "fena", "label": "Bank Transfer (Fena)"}
        ]
    })))
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct ProductFullResponse {
    pub product: ProductRow,
    pub variants: Vec<VariantWithBatches>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct VariantWithBatches {
    pub variant: VariantRow,
    pub batches: Vec<BatchInfo>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, sqlx::FromRow)]
pub struct BatchInfo {
    pub id: uuid::Uuid,
    pub batch_number: String,
    pub quantity: i32,
    pub remaining_quantity: i32,
    pub cost_price: rust_decimal::Decimal,
    pub manufacturing_date: Option<chrono::NaiveDate>,
    pub expiry_date: Option<chrono::NaiveDate>,
    pub status: String,
    pub lot_number: Option<String>,
    /// Wave 4 / Task 9 — public certificate-of-analysis URLs surfaced
    /// through the /api/v1/products/{slug}/full endpoint so the public
    /// product page can render batch cards with download links.
    /// HPLC assay purity value, when published (e.g. 99.2 = 99.2%).
    pub purity: Option<rust_decimal::Decimal>,
    pub purity_coa_url: Option<String>,
    pub heavy_metals_coa_url: Option<String>,
    pub endotoxin_coa_url: Option<String>,
    /// Wave 4 / Task 12 — labels a batch with the constituent peptide it
    /// carries. Null on individual-product batches; set on blend-product
    /// batches so the public product page can group COA cards by peptide
    /// (e.g. BPC-157 / TB-500 / GHK-Cu for the GLOW blend).
    pub constituent_label: Option<String>,
    /// Per-constituent purity/content measurements (JSONB array of
    /// `BatchConstituent` objects). `None` when the batch has no entered
    /// measurements.
    pub constituents: Option<serde_json::Value>,
}

// ── Semantic dish search (Wave S) ──────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct BackfillQuery {
    /// Max rows to embed per call (incremental backfill).
    #[serde(default = "default_backfill_batch")]
    pub batch: i64,
}
const fn default_backfill_batch() -> i64 {
    200
}

/// `POST /admin/search/backfill` — embed products where
/// `embedding IS NULL` (incremental; repeat until it reports 0).
///
/// The same batching and validation the background worker uses
/// (`ecom_worker::embedding_backfill`): one sidecar call and one
/// `UPDATE` per wave, vectors checked against `vector(384)` before they
/// are stored, and a poisoned row costs itself alone rather than
/// aborting the run. Requires the local embeddings sidecar; 503 when
/// unavailable.
pub async fn backfill_embeddings(
    _auth: crate::middleware::auth::RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<BackfillQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    use ecom_worker::embedding_backfill::{
        BackfillConfig, BatchResult, EmbeddingClient, PendingProduct, split_wave,
    };

    let config = BackfillConfig::from_env();
    let client = EmbeddingClient::new(
        &config.sidecar_url,
        &config.model,
        Duration::from_secs(config.timeout_secs),
    );
    // Probe the sidecar once — fail fast with an honest status.
    if client.embed("probe").await.is_none() {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "Embeddings sidecar unavailable (EMBEDDINGS_URL)"
        )));
    }
    let rows: Vec<(Uuid, String, Option<String>, Option<String>)> = sqlx::query_as(
        r"SELECT id, name, category, description FROM products
          WHERE is_active = true AND embedding IS NULL LIMIT $1",
    )
    .bind(params.batch)
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let products: Vec<PendingProduct> = rows
        .into_iter()
        .map(|(id, name, category, description)| PendingProduct {
            id,
            name,
            category,
            description,
        })
        .collect();
    let texts: Vec<String> = products
        .iter()
        .map(PendingProduct::embedding_text)
        .collect();

    let mut refused = 0usize;
    let mut embedded = 0usize;
    if !products.is_empty() {
        let vectors = match client.embed_batch(&texts).await {
            Ok(BatchResult::Vectors(v)) if v.len() == products.len() => v,
            Ok(BatchResult::Unavailable) => {
                return Err(CoreError::Internal(anyhow::anyhow!(
                    "Embeddings sidecar became unavailable mid-run"
                )));
            }
            // Wrong vector count: nothing is written — a vector aligned to
            // the wrong product is worse than no vector at all.
            Ok(_) => {
                return Err(CoreError::Internal(anyhow::anyhow!(
                    "Embeddings sidecar returned an unexpected number of vectors"
                )));
            }
            Err(e) => {
                return Err(CoreError::Internal(e.into()));
            }
        };

        let split = split_wave(&products, &vectors);
        for (id, reason) in &split.refused {
            tracing::warn!(product = %id, reason, "embedding refused — product left unembedded");
        }
        refused = split.refused.len();
        if !split.storable.is_empty() {
            let ids: Vec<Uuid> = split.storable.iter().map(|(id, _)| *id).collect();
            let lits: Vec<String> = split.storable.iter().map(|(_, l)| l.clone()).collect();
            embedded = usize::try_from(
                sqlx::query(
                    "UPDATE products p SET embedding = v.vec::vector, updated_at = now()
                       FROM unnest($1::uuid[], $2::text[]) AS v(id, vec)
                      WHERE p.id = v.id AND p.embedding IS NULL",
                )
                .bind(&ids)
                .bind(&lits)
                .execute(state.pool())
                .await
                .map_err(|e| CoreError::Internal(e.into()))?
                .rows_affected(),
            )
            .unwrap_or(0);
        }
    }

    let remaining: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM products WHERE is_active = true AND embedding IS NULL",
    )
    .fetch_one(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "embedded": embedded,
        "refused": refused,
        "remaining": remaining.0,
    }))))
}

/// `GET /api/v1/search/dishes?q=` — fused product search across all vendors.
///
/// Runs both retrievers the engine has — the keyword path (tsvector/trigram
/// via `CatalogPort`) and the semantic path (`products.embedding` via pgvector)
/// — and merges them with reciprocal rank fusion, so a document both agree on
/// outranks one a single retriever likes. Fusion is additive by construction:
/// with the embedding sidecar down, an un-embedded catalog, or
/// `SEARCH_FUSION=false`, the answer is exactly the pre-fusion behaviour, and
/// the response `mode` says which retriever(s) actually contributed.
pub async fn semantic_dish_search(
    State(state): State<AppState>,
    Query(params): Query<SuggestParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    const LIMIT: usize = 12;

    let q = params.q.as_deref().unwrap_or_default().trim();
    if q.is_empty() {
        return Ok(Json(ApiResponse::ok(
            serde_json::json!({ "dishes": [], "mode": "empty" }),
        )));
    }

    // Keyword retriever: always available, so it is fetched unconditionally.
    let (rows, _total) = state
        .product_repo()
        .search_with_filters_summary(
            Some(q),
            None,
            None,
            None,
            None,
            1,
            i64::try_from(LIMIT).unwrap_or(i64::MAX),
            None,
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let keyword = crate::services::fused_search::Candidates::new(
        rows.into_iter()
            .map(|p| crate::services::fused_search::DishHit {
                id: p.id,
                name: p.name,
                category: Some(p.category).filter(|c| !c.is_empty()),
                display_price: p.display_price,
                vendor_id: p.vendor_id,
            })
            .collect(),
    );

    // Semantic retriever: best-effort. A down sidecar or a failed query is an
    // empty list, not an error — search must survive the embeddings being
    // unavailable, which is the whole reason the fusion contract is
    // "degrade to the other list" rather than "fail".
    let client = crate::http_client::build_http_client();
    let semantic = match crate::services::semantic_search::embed(&client, q).await {
        Some(qvec) => crate::services::fused_search::semantic_candidates(
            state.pool(),
            &qvec,
            crate::services::fused_search::CANDIDATE_DEPTH.min(LIMIT),
        )
        .await
        .unwrap_or_default(),
        None => crate::services::fused_search::Candidates::default(),
    };

    let fused = if crate::services::fused_search::fusion_enabled() {
        crate::services::fused_search::fuse(&keyword, &semantic, LIMIT)?
    } else {
        // Kill switch: reproduce the pre-fusion answer exactly.
        crate::services::fused_search::fuse_legacy(&keyword, &semantic, LIMIT)?
    };

    // Response labels are the pre-existing API contract: "trigram" and
    // "semantic" must keep their meaning for existing clients, so keyword-only
    // is still reported as "trigram". "fused" is the only new value.
    let mode = match fused.mode {
        crate::services::fused_search::SearchMode::Keyword => "trigram",
        crate::services::fused_search::SearchMode::Semantic => "semantic",
        crate::services::fused_search::SearchMode::Fused => "fused",
    };

    let dishes: Vec<serde_json::Value> = fused
        .hits
        .iter()
        .map(|h| {
            serde_json::json!({
                "id": h.id, "name": h.name, "category": h.category,
                "display_price": h.display_price, "vendor_id": h.vendor_id,
            })
        })
        .collect();
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "dishes": dishes, "mode": mode }),
    )))
}
