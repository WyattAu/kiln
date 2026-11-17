//! Content blocks (G-STORE-02 slice 1): admin CRUD + public page render.
//!
//! Block payloads are validated per type at the admin boundary:
//!   hero      {title, subtitle?, cta_label?, cta_href?, image_url?}
//!   rich_text {html}
//!   cta       {title, subtitle?, cta_label, cta_href}
//! The public endpoint serves enabled blocks only, position-ordered.

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::content_block_repo::{ContentBlockRepo, ContentBlockRow};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

const BLOCK_TYPES: [&str; 8] = [
    "hero",
    "rich_text",
    "cta",
    "product_grid",
    "testimonials",
    "image_banner",
    "feature_grid",
    "faq",
];

fn opt_str(payload: &Value, key: &str, max: usize) -> Result<(), CoreError> {
    if let Some(v) = payload.get(key) {
        let s = v
            .as_str()
            .ok_or_else(|| CoreError::BadRequest(format!("{key} must be a string")))?;
        if s.len() > max {
            return Err(CoreError::BadRequest(format!(
                "{key} must be at most {max} characters"
            )));
        }
        // CTA/image hrefs must be root-relative or absolute https.
        if (key == "cta_href" || key == "image_url")
            && !s.starts_with('/')
            && !s.starts_with("https://")
        {
            return Err(CoreError::BadRequest(format!(
                "{key} must be a root-relative path or https URL"
            )));
        }
    }
    Ok(())
}

fn req_str_entry(entry: &Value, key: &str, max: usize, index: usize) -> Result<(), CoreError> {
    let s = entry
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| CoreError::BadRequest(format!("entries[{index}].{key} is required")))?;
    if s.len() > max {
        return Err(CoreError::BadRequest(format!(
            "entries[{index}].{key} must be at most {max} characters"
        )));
    }
    Ok(())
}

fn req_str(payload: &Value, key: &str, max: usize) -> Result<(), CoreError> {
    let s = payload
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| CoreError::BadRequest(format!("{key} is required")))?;
    if s.len() > max {
        return Err(CoreError::BadRequest(format!(
            "{key} must be at most {max} characters"
        )));
    }
    Ok(())
}

/// Validate a block payload per its type.

fn opt_str_entry(payload: &Value, key: &str, max: usize, index: usize) -> Result<(), CoreError> {
    if let Some(v) = payload.get(key) {
        let s = v.as_str().ok_or_else(|| {
            CoreError::BadRequest(format!("items[{index}].{key} must be a string"))
        })?;
        if s.len() > max {
            return Err(CoreError::BadRequest(format!(
                "items[{index}].{key} must be at most {max} characters"
            )));
        }
    }
    Ok(())
}

pub fn validate_payload(block_type: &str, payload: &Value) -> Result<(), CoreError> {
    let Some(map) = payload.as_object() else {
        return Err(CoreError::BadRequest("payload must be an object".into()));
    };
    if map.len() > 8 {
        return Err(CoreError::BadRequest("payload has too many keys".into()));
    }
    match block_type {
        "hero" => {
            req_str(payload, "title", 200)?;
            opt_str(payload, "subtitle", 500)?;
            opt_str(payload, "cta_label", 100)?;
            opt_str(payload, "cta_href", 500)?;
            opt_str(payload, "image_url", 500)?;
        }
        "rich_text" => {
            let html = payload
                .get("html")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| CoreError::BadRequest("html is required".into()))?
                .to_string();
            if html.len() > 20_000 {
                return Err(CoreError::BadRequest(
                    "html must be at most 20000 characters".into(),
                ));
            }
            // Crude script guard: the storefront renders blocks as HTML.
            let lowered = html.to_lowercase();
            if lowered.contains("<script")
                || lowered.contains("javascript:")
                || lowered.contains("onerror=")
            {
                return Err(CoreError::BadRequest(
                    "html must not contain script elements or inline handlers".into(),
                ));
            }
        }
        "cta" => {
            req_str(payload, "title", 200)?;
            opt_str(payload, "subtitle", 500)?;
            req_str(payload, "cta_label", 100)?;
            req_str(payload, "cta_href", 500)?;
            let href = payload
                .get("cta_href")
                .and_then(Value::as_str)
                .ok_or_else(|| CoreError::BadRequest("cta_href is required".into()))?;
            if !href.starts_with('/') && !href.starts_with("https://") {
                return Err(CoreError::BadRequest(
                    "cta_href must be root-relative or https".into(),
                ));
            }
        }
        "product_grid" => {
            opt_str(payload, "title", 200)?;
            let limit = payload.get("limit").and_then(Value::as_u64).unwrap_or(4);
            if !(1..=12).contains(&limit) {
                return Err(CoreError::BadRequest(
                    "limit must be between 1 and 12".into(),
                ));
            }
        }
        "testimonials" => {
            opt_str(payload, "title", 200)?;
            let Some(entries) = payload.get("entries").and_then(Value::as_array) else {
                return Err(CoreError::BadRequest(
                    "entries is required (array of {author, text})".into(),
                ));
            };
            if entries.is_empty() || entries.len() > 10 {
                return Err(CoreError::BadRequest(
                    "entries must have 1..=10 items".into(),
                ));
            }
            for (i, entry) in entries.iter().enumerate() {
                req_str_entry(entry, "author", 100, i)?;
                req_str_entry(entry, "text", 1000, i)?;
            }
        }
        other => {
            return Err(CoreError::BadRequest(format!(
                "unknown block_type '{other}' (allowed: hero, rich_text, cta, \
                 product_grid, testimonials)"
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct CreateBlockRequest {
    /// Page identifier (slice 1 supports `home`).
    pub page_key: String,
    pub block_type: String,
    pub payload: Value,
}

#[derive(Debug, Deserialize)]
pub struct UpdateBlockRequest {
    pub payload: Option<Value>,
    pub enabled: Option<bool>,
    pub position: Option<i32>,
}

fn block_json(row: &ContentBlockRow) -> Value {
    json!({
        "id": row.id,
        "page_key": row.page_key,
        "position": row.position,
        "block_type": row.block_type,
        "payload": row.payload,
        "enabled": row.enabled,
        "updated_at": row.updated_at,
    })
}

/// GET /api/v1/pages/{page_key} — public: enabled blocks in order.
pub async fn public_page(
    State(state): State<AppState>,
    Path(page_key): Path<String>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let repo = ContentBlockRepo::new(state.pool().clone());
    let rows = repo
        .list_enabled(&page_key)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(serde_json::json!({
        "page_key": page_key,
        "blocks": rows,
    })))
}

/// GET /api/v1/admin/content-blocks?page_key=home — admin list.
pub async fn list_blocks(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<PageQuery>,
) -> Result<Json<ApiResponse<Vec<Value>>>, CoreError> {
    let repo = ContentBlockRepo::new(state.pool().clone());
    let rows = repo
        .list_all(&q.page_key)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rows.iter().map(block_json).collect())))
}

#[derive(Debug, Deserialize)]
pub struct PageQuery {
    pub page_key: String,
}

/// POST /api/v1/admin/content-blocks — create a block.
pub async fn create_block(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<CreateBlockRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    if body.page_key.is_empty() || body.page_key.len() > 64 {
        return Err(CoreError::BadRequest(
            "page_key must be 1..=64 characters".into(),
        ));
    }
    if !BLOCK_TYPES.contains(&body.block_type.as_str()) {
        return Err(CoreError::BadRequest(format!(
            "unknown block_type '{}' (allowed: {})",
            body.block_type,
            BLOCK_TYPES.join(", ")
        )));
    }
    validate_payload(&body.block_type, &body.payload)?;
    let repo = ContentBlockRepo::new(state.pool().clone());
    let row = repo
        .create(&body.page_key, &body.block_type, &body.payload)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(block_json(&row))))
}

/// PATCH /api/v1/admin/content-blocks/{id} — payload/enable/position.
pub async fn update_block(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateBlockRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let repo = ContentBlockRepo::new(state.pool().clone());
    let row = repo
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::BadRequest("block not found".into()))?;
    if let Some(payload) = &body.payload {
        validate_payload(&row.block_type, payload)?;
        repo.update_payload(id, payload)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    }
    if let Some(enabled) = body.enabled {
        repo.set_enabled(id, enabled)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    }
    if let Some(position) = body.position {
        if position < 0 {
            return Err(CoreError::BadRequest("position must be >= 0".into()));
        }
        repo.move_to(id, position)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    }
    let row = repo
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::BadRequest("block not found".into()))?;
    Ok(Json(ApiResponse::ok(block_json(&row))))
}

/// DELETE /api/v1/admin/content-blocks/{id}.
pub async fn delete_block(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let repo = ContentBlockRepo::new(state.pool().clone());
    let deleted = repo
        .delete(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !deleted {
        return Err(CoreError::BadRequest("block not found".into()));
    }
    Ok(Json(ApiResponse::ok(json!({ "deleted": true }))))
}
