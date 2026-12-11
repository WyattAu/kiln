use axum::Json;
use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use uuid::Uuid;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;
use ecom_core::{ApiResponse, CoreError, PaginationParams};

use ecom_db::repositories::{
    seo_backlink_repo, seo_glossary_repo, seo_internal_link_repo, seo_redirect_repo,
};

// ── SEO Redirects ────────────────────────────────────────────────

/// GET /api/v1/seo/redirects — public feed of active redirects for
/// storefront build-time `_redirects` generation (no notes, no auth).
pub async fn public_redirects(
    State(state): State<AppState>,
    Query(q): Query<PaginationParams>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let limit = i64::from(q.per_page()).clamp(1, 5000);
    let offset = i64::try_from(q.offset()).unwrap_or(0);
    let items = state
        .seo_redirect_repo()
        .list_active_public(limit, offset)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let items: Vec<serde_json::Value> = items
        .iter()
        .map(|r| {
            serde_json::json!({
                "source_path": r.source_path,
                "target_path": r.target_path,
                "status_code": r.status_code,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "data": items })))
}

pub async fn list_redirects(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<PaginationParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(q.per_page());
    let offset = i64::try_from(q.offset()).unwrap_or(0);

    let (items, total) = state
        .seo_redirect_repo()
        .list(limit, offset)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": items,
        "total": total,
        "page": q.page(),
        "per_page": q.per_page(),
    }))))
}

pub async fn create_redirect(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<seo_redirect_repo::CreateSeoRedirect>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let item = state
        .seo_redirect_repo()
        .insert(&body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": item }))))
}

pub async fn update_redirect(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<seo_redirect_repo::UpdateSeoRedirect>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let item = state
        .seo_redirect_repo()
        .update(id, &body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": item }))))
}

pub async fn delete_redirect(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<bool>>, CoreError> {
    state
        .seo_redirect_repo()
        .delete(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(true)))
}

pub async fn bulk_insert_redirects(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<Vec<seo_redirect_repo::CreateSeoRedirect>>,
) -> Result<Json<ApiResponse<u64>>, CoreError> {
    let count = state
        .seo_redirect_repo()
        .bulk_insert(&body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(count)))
}

// ── SEO Backlinks ────────────────────────────────────────────────

/// Backlink-list filter params (everything except pagination).
///
/// Kept SEPARATE from [`PaginationParams`] (rather than `#[serde(flatten)]`)
/// because flatten breaks `serde_urlencoded`'s numeric parsing — same bug
/// and same fix as `routes/customers.rs` / `routes/products.rs`.
#[derive(Debug, serde::Deserialize, Default)]
pub struct BacklinkQuery {
    pub status: Option<String>,
    pub source_domain: Option<String>,
    pub min_da: Option<i32>,
}

pub async fn list_backlinks(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(pagination): Query<PaginationParams>,
    Query(q): Query<BacklinkQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(pagination.per_page());
    let offset = i64::try_from(pagination.offset()).unwrap_or(0);

    let filter = seo_backlink_repo::BacklinkFilter {
        status: q.status,
        source_domain: q.source_domain,
        min_da: q.min_da,
    };

    let (items, total) = state
        .seo_backlink_repo()
        .list(limit, offset, &filter)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": items,
        "total": total,
        "page": pagination.page(),
        "per_page": pagination.per_page(),
    }))))
}

pub async fn create_backlink(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<seo_backlink_repo::CreateSeoBacklink>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let item = state
        .seo_backlink_repo()
        .insert(&body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": item }))))
}

pub async fn update_backlink(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<seo_backlink_repo::UpdateSeoBacklink>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let item = state
        .seo_backlink_repo()
        .update(id, &body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": item }))))
}

pub async fn delete_backlink(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<bool>>, CoreError> {
    state
        .seo_backlink_repo()
        .delete(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(true)))
}

pub async fn backlink_stats(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let summary = state
        .seo_backlink_repo()
        .stats()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "data": summary }),
    )))
}

// ── SEO Internal Links ───────────────────────────────────────────

pub async fn list_internal_links(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<PaginationParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(q.per_page());
    let offset = i64::try_from(q.offset()).unwrap_or(0);

    let (items, total) = state
        .seo_internal_link_repo()
        .list(limit, offset)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": items,
        "total": total,
        "page": q.page(),
        "per_page": q.per_page(),
    }))))
}

pub async fn get_links_for_source(
    State(state): State<AppState>,
    Path((source_type, source_slug)): Path<(String, String)>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let items = state
        .seo_internal_link_repo()
        .get_for_source(&source_type, &source_slug)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": items }))))
}

pub async fn create_internal_link(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<seo_internal_link_repo::CreateSeoInternalLink>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let item = state
        .seo_internal_link_repo()
        .insert(&body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": item }))))
}

pub async fn delete_internal_link(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<bool>>, CoreError> {
    state
        .seo_internal_link_repo()
        .delete(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(true)))
}

// ── SEO Glossary ─────────────────────────────────────────────────

#[derive(serde::Deserialize, Default)]
pub struct GlossaryQuery {
    pub category: Option<String>,
}

pub async fn list_glossary_published(
    State(state): State<AppState>,
    Query(q): Query<GlossaryQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let items = state
        .seo_glossary_repo()
        .list_published(q.category.as_deref())
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": items }))))
}

pub async fn get_glossary_term(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let item = state
        .seo_glossary_repo()
        .get_by_slug(&slug)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Glossary term not found".into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": item }))))
}

pub async fn list_glossary_all(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<PaginationParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(q.per_page());
    let offset = i64::try_from(q.offset()).unwrap_or(0);

    let (items, total) = state
        .seo_glossary_repo()
        .list_all(limit, offset)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": items,
        "total": total,
        "page": q.page(),
        "per_page": q.per_page(),
    }))))
}

pub async fn create_glossary_term(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<seo_glossary_repo::CreateSeoGlossary>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let item = state
        .seo_glossary_repo()
        .insert(&body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": item }))))
}

pub async fn update_glossary_term(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<seo_glossary_repo::UpdateSeoGlossary>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let item = state
        .seo_glossary_repo()
        .update(id, &body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": item }))))
}

pub async fn delete_glossary_term(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<bool>>, CoreError> {
    state
        .seo_glossary_repo()
        .delete(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(true)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: `BacklinkQuery` flattened `PaginationParams`, which 400s
    /// `?page=1` ("invalid type: string \"1\", expected u32"). The handler
    /// now extracts pagination and filters independently — this asserts the
    /// exact serde behavior axum's `Query` extractors get (`serde_urlencoded`).
    #[test]
    fn backlink_query_string_parses_into_both_extractors() {
        const Q: &str = "page=2&per_page=50&min_da=40&status=live";

        let pagination: PaginationParams =
            serde_urlencoded::from_str(Q).expect("pagination extractor must accept the query");
        assert_eq!(pagination.page, Some(2));
        assert_eq!(pagination.per_page, Some(50));

        let filter: BacklinkQuery =
            serde_urlencoded::from_str(Q).expect("filter extractor must accept the query");
        assert_eq!(filter.status.as_deref(), Some("live"));
        assert_eq!(filter.min_da, Some(40));
        assert!(filter.source_domain.is_none());
    }
}

// ── Sitemap + robots ─────────────────────────────────────────────

/// GET /api/v1/seo/sitemap.xml — product + blog sitemap with hreflang
/// alternates (default locale unprefixed, others under /{locale}/).
pub async fn sitemap_xml(
    State(state): State<AppState>,
) -> Result<axum::response::Response, CoreError> {
    let base = state
        .config()
        .public_base_url
        .trim_end_matches('/')
        .to_string();
    let locs = state.brand_config().localization.enabled_locales.clone();
    let default_locale = state.brand_config().localization.default_locale.clone();
    let alt_prefixes: Vec<(String, String)> = locs
        .iter()
        .map(|l| {
            if *l == default_locale {
                (l.clone(), String::new())
            } else {
                (l.clone(), l.clone())
            }
        })
        .collect();

    let header = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" ",
        "xmlns:xhtml=\"http://www.w3.org/1999/xhtml\">\n",
    );
    let mut xml = String::from(header);

    let entry = |loc: String, lastmod: Option<String>, alts: &[(String, String)]| {
        let mut url = format!("  <url><loc>{loc}</loc>");
        for (lang, prefix) in alts {
            let alt = if prefix.is_empty() {
                loc.clone()
            } else {
                loc.replace(&format!("{base}/"), &format!("{base}/{prefix}/"))
            };
            url.push_str(&format!(
                "<xhtml:link rel=\"alternate\" hreflang=\"{lang}\" href=\"{alt}\"/>"
            ));
        }
        if let Some(m) = lastmod {
            url.push_str(&format!("<lastmod>{m}</lastmod>"));
        }
        url.push_str("</url>\n");
        url
    };

    let root_alts: Vec<(String, String)> = alt_prefixes.clone();
    xml.push_str(&entry(format!("{base}/"), None, &root_alts));

    let products: Vec<(String, Option<chrono::DateTime<chrono::Utc>>)> = sqlx::query_as(
        r"SELECT slug, updated_at FROM products WHERE is_active = true ORDER BY slug",
    )
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    for (slug, updated) in products {
        let lastmod = updated.map(|t| t.format("%Y-%m-%d").to_string());
        xml.push_str(&entry(
            format!("{base}/products/{slug}"),
            lastmod,
            &alt_prefixes,
        ));
    }

    let posts: Vec<(String, Option<chrono::DateTime<chrono::Utc>>)> = sqlx::query_as(
        r"SELECT slug, updated_at FROM blog_posts
            WHERE published_at IS NOT NULL AND published_at <= now()
            ORDER BY slug",
    )
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    for (slug, updated) in posts {
        let lastmod = updated.map(|t| t.format("%Y-%m-%d").to_string());
        xml.push_str(&entry(
            format!("{base}/blog/{slug}"),
            lastmod,
            &alt_prefixes,
        ));
    }

    xml.push_str("</urlset>\n");
    Ok((
        [(
            axum::http::header::CONTENT_TYPE,
            "application/xml; charset=utf-8",
        )],
        xml,
    )
        .into_response())
}

/// GET /api/v1/seo/robots.txt — allow all + sitemap pointer.
pub async fn robots_txt(
    State(state): State<AppState>,
) -> Result<axum::response::Response, CoreError> {
    let base = state
        .config()
        .public_base_url
        .trim_end_matches('/')
        .to_string();
    let mut body = String::from("User-agent: *\nAllow: /\n\n");
    body.push_str(&format!("Sitemap: {base}/api/v1/seo/sitemap.xml\n"));
    Ok((
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; charset=utf-8",
        )],
        body,
    )
        .into_response())
}
