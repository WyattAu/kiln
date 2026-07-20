use axum::Json;
use axum::extract::{Path, Query, State};
use uuid::Uuid;

use crate::middleware::auth::{RequireAdmin, RequireAdminOrManager};
use crate::state::AppState;
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};

use ecom_db::repositories::customer_repo;

// ── Customer Management ──────────────────────────────────────────

pub async fn list_customers(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(q): Query<CustomerQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(q.pagination.per_page());
    let offset = i64::try_from(q.pagination.offset()).unwrap_or(0);

    let filter = customer_repo::CustomerFilter {
        search: q.search.clone(),
        tag: q.tag.clone(),
        min_orders: q.min_orders,
        min_spend: q.min_spend,
        sort_by: q.sort_by.clone(),
    };

    let (items, total) = state
        .customer_repo()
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

pub async fn get_customer(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(user_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let customer = state
        .customer_repo()
        .get(user_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Customer not found".into()))?;

    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "data": customer }),
    )))
}

pub async fn get_customer_orders(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(user_id): Path<Uuid>,
    Query(q): Query<PaginationParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(q.per_page());
    let offset = i64::try_from(q.offset()).unwrap_or(0);

    let orders = state
        .customer_repo()
        .get_orders(user_id, limit, offset)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": orders }))))
}

pub async fn update_customer_metadata(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<customer_repo::UpdateCustomerMetadata>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let metadata = state
        .customer_repo()
        .update_metadata(user_id, &body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "data": metadata }),
    )))
}

// ── Stock Adjustments ────────────────────────────────────────────

pub async fn list_stock_adjustments(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(q): Query<PaginationParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(q.per_page());
    let offset = i64::try_from(q.offset()).unwrap_or(0);

    let (items, total) = state
        .stock_adjustment_repo()
        .list_all(limit, offset)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": items,
        "total": total,
    }))))
}

pub async fn create_stock_adjustment(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<customer_repo::CreateStockAdjustment>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let adjustment = state
        .stock_adjustment_repo()
        .create(&body, None)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "data": adjustment }),
    )))
}

// ── Query Types ──────────────────────────────────────────────────

#[derive(serde::Deserialize, Default)]
pub struct CustomerQuery {
    #[serde(flatten)]
    pub pagination: PaginationParams,
    pub search: Option<String>,
    pub tag: Option<String>,
    pub min_orders: Option<i32>,
    pub min_spend: Option<f64>,
    pub sort_by: Option<String>,
}
