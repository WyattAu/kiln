use axum::Json;
use axum::extract::{Path, Query, State};
use uuid::Uuid;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;
use ecom_core::{ApiResponse, CoreError, PaginationParams};

use ecom_db::repositories::{
    seo_backlink_repo, seo_glossary_repo, seo_internal_link_repo, seo_redirect_repo,
};

// ── SEO Redirects ────────────────────────────────────────────────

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

#[derive(serde::Deserialize, Default)]
pub struct BacklinkQuery {
    #[serde(flatten)]
    pub pagination: PaginationParams,
    pub status: Option<String>,
    pub source_domain: Option<String>,
    pub min_da: Option<i32>,
}

pub async fn list_backlinks(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<BacklinkQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(q.pagination.per_page());
    let offset = i64::try_from(q.pagination.offset()).unwrap_or(0);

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
        "page": q.pagination.page(),
        "per_page": q.pagination.per_page(),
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
