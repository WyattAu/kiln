//! Versioned public integration API (G-PLATFORM-01).
//!
//! Read-only, API-key-scoped endpoints for merchant integrations
//! (app marketplaces, ERP/order-sync clients). Each handler enforces a
//! scope via [`ApiKeyAuth::require`]; keys are created in the admin
//! with the allowed scope set (e.g. `products:read`, `orders:read`).
//!
//! Stability promise: these paths are part of the served OpenAPI
//! contract (`GET /api/v1/openapi.json`) and follow the ratchet rule —
//! additive changes only, breaking changes require a version bump.

use axum::extract::{Path, Query, State};
use axum::Json;
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::middleware::auth::ApiKeyAuth;
use crate::state::AppState;

/// Public product shape: catalog fields only, no cost/vendor internals.
#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct PublicProduct {
    pub id: uuid::Uuid,
    pub slug: String,
    pub title: String,
    pub description: Option<String>,
    pub price: rust_decimal::Decimal,
    pub stock: i32,
    pub is_active: bool,
}

/// GET /api/v1/public/products — paginated catalog for integrations.
#[utoipa::path(
    get,
    path = "/api/v1/public/products",
    tag = "public-integration",
    params(
        ("page" = Option<u32>, Query, description = "1-based page number (default 1)"),
        ("per_page" = Option<u32>, Query, description = "Items per page, 1..=100 (default 20)"),
    ),
    responses(
        (status = 200, description = "Paginated products"),
        (status = 403, description = "API key missing scope products:read"),
    )
)]
pub async fn list_products(
    key: ApiKeyAuth,
    State(state): State<AppState>,
    Query(params): Query<Pagination>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    key.require("products:read")?;
    let page = i64::from(params.page.unwrap_or(1).max(1));
    let per_page = i64::from(params.per_page.unwrap_or(20).clamp(1, 100));
    let rows: Vec<PublicProduct> = sqlx::query_as(
        r"SELECT id, slug, name AS title, description, price, stock, is_active
             FROM products
            WHERE is_active = true
            ORDER BY created_at DESC
            LIMIT $1 OFFSET $2",
    )
    .bind(per_page)
    .bind((page - 1) * per_page)
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    let total: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM products WHERE is_active = true",
    )
    .fetch_one(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": rows,
        "page": page,
        "per_page": per_page,
        "total": total.0,
    }))))
}

#[derive(Debug, Deserialize)]
pub struct Pagination {
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

/// Public order shape: fulfillment fields only — no customer PII
/// (email/names/phone stay first-party).
#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct PublicOrder {
    pub id: uuid::Uuid,
    pub order_number: String,
    pub status: String,
    pub subtotal: rust_decimal::Decimal,
    pub shipping_cost: rust_decimal::Decimal,
    pub total: rust_decimal::Decimal,
    pub currency: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// GET /api/v1/public/orders — paginated orders for integrations.
#[utoipa::path(
    get,
    path = "/api/v1/public/orders",
    tag = "public-integration",
    params(
        ("page" = Option<u32>, Query, description = "1-based page number (default 1)"),
        ("per_page" = Option<u32>, Query, description = "Items per page, 1..=100 (default 20)"),
        ("status" = Option<String>, Query, description = "Filter by order status"),
    ),
    responses(
        (status = 200, description = "Paginated orders (PII-trimmed)"),
        (status = 403, description = "API key missing scope orders:read"),
    )
)]
pub async fn list_orders(
    key: ApiKeyAuth,
    State(state): State<AppState>,
    Query(params): Query<OrderQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    key.require("orders:read")?;
    let page = i64::from(params.page.unwrap_or(1).max(1));
    let per_page = i64::from(params.per_page.unwrap_or(20).clamp(1, 100));
    let offset = (page - 1) * per_page;
    let rows: Vec<PublicOrder> = sqlx::query_as(
        r"SELECT id, order_number, status::text AS status, subtotal,
                  shipping_cost, total, currency, created_at
             FROM orders
            WHERE ($1::text IS NULL OR status::text = $1)
            ORDER BY created_at DESC
            LIMIT $2 OFFSET $3",
    )
    .bind(&params.status)
    .bind(per_page)
    .bind(offset)
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    let total: (i64,) = sqlx::query_as(
        r"SELECT COUNT(*) FROM orders
           WHERE ($1::text IS NULL OR status::text = $1)",
    )
    .bind(&params.status)
    .fetch_one(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": rows,
        "page": page,
        "per_page": per_page,
        "total": total.0,
    }))))
}

#[derive(Debug, Deserialize)]
pub struct OrderQuery {
    pub page: Option<u32>,
    pub per_page: Option<u32>,
    pub status: Option<String>,
}

/// GET /api/v1/public/orders/{id} — one order (PII-trimmed) with items.
#[utoipa::path(
    get,
    path = "/api/v1/public/orders/{id}",
    tag = "public-integration",
    params(("id" = uuid::Uuid, Path, description = "Order UUID")),
    responses(
        (status = 200, description = "Order with line items"),
        (status = 404, description = "Order not found"),
        (status = 403, description = "API key missing scope orders:read"),
    )
)]
pub async fn get_order(
    key: ApiKeyAuth,
    State(state): State<AppState>,
    Path(id): Path<uuid::Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    key.require("orders:read")?;
    let order: Option<PublicOrder> = sqlx::query_as(
        r"SELECT id, order_number, status::text AS status, subtotal,
                  shipping_cost, total, currency, created_at
             FROM orders WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    let Some(order) = order else {
        return Err(CoreError::BadRequest("order not found".into()));
    };
    let items: Vec<serde_json::Value> = sqlx::query(
        r"SELECT to_jsonb(oi) - 'id' - 'order_id' AS item
             FROM order_items oi WHERE oi.order_id = $1",
    )
    .bind(id)
    .try_map(|row: sqlx::postgres::PgRow| {
        row.try_get::<serde_json::Value, _>("item")
    })
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "order": order,
        "items": items,
    }))))
}
