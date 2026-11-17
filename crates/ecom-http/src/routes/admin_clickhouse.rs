//! Admin: ClickHouse analytics plane queries (G-ANALYTICS-02 slice 1).
//!
//! All handlers degrade gracefully: when `CLICKHOUSE_URL` is unset the
//! endpoints report `enabled: false` instead of erroring — the plane is
//! optional infrastructure.

use axum::Json;
use axum::extract::{Query, State};
use ecom_core::{ApiResponse, CoreError};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

fn ch_base(state: &AppState) -> Option<String> {
    let url = state.config().clickhouse_url.trim().to_string();
    if url.is_empty() {
        None
    } else {
        Some(url.trim_end_matches('/').to_string())
    }
}

async fn ch_query(
    client: &reqwest::Client,
    base: &str,
    database: &str,
    stmt: &str,
) -> Result<String, CoreError> {
    // GET, not POST: ClickHouse rejects bodyless POSTs with 411
    // Length Required (queries carry no body).
    let resp = client
        .get(base)
        .query(&[("query", stmt), ("database", database)])
        .send()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(CoreError::Internal(anyhow::anyhow!(
            "clickhouse returned {}: {}",
            status,
            body.chars().take(300).collect::<String>()
        )));
    }
    resp.text().await.map_err(|e| CoreError::Internal(e.into()))
}

/// GET /api/v1/admin/analytics/clickhouse/status
pub async fn status(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let Some(base) = ch_base(&state) else {
        return Ok(Json(ApiResponse::ok(json!({
            "enabled": false,
            "hint": "set CLICKHOUSE_URL (docker compose -f docker-compose.analytics.yml up -d)",
        }))));
    };
    let database = state.config().clickhouse_database.clone();
    let client = reqwest::Client::new();
    let count = ch_query(
        &client,
        &base,
        &database,
        "SELECT count() FROM orders_mirror FINAL",
    )
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(json!({
        "enabled": true,
        "database": database,
        "orders_mirror_rows": count.trim(),
    }))))
}

#[derive(Debug, Deserialize)]
pub struct RevenueByDayQuery {
    pub days: Option<u32>,
}

/// GET /api/v1/admin/analytics/clickhouse/top-page-types — CH-backed
/// view counts by page type (the ingestion-breadth proof for the plane).
#[derive(Debug, Deserialize)]
pub struct DaysQuery {
    pub days: Option<u32>,
}

pub async fn top_page_types(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DaysQuery>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let Some(base) = ch_base(&state) else {
        return Ok(Json(ApiResponse::ok(json!({
            "enabled": false,
            "page_types": [],
        }))));
    };
    let days = q.days.unwrap_or(30).clamp(1, 365);
    let database = state.config().clickhouse_database.clone();
    let client = reqwest::Client::new();
    let stmt = format!(
        "SELECT page_type, count() AS views \
         FROM page_views_mirror FINAL \
         WHERE created_at >= now() - INTERVAL {days} DAY \
         GROUP BY page_type ORDER BY views DESC LIMIT 10",
    );
    let raw = ch_query(&client, &base, &database, &stmt)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let page_types: Vec<Value> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let parts: Vec<&str> = l.split('\t').collect();
            json!({
                "page_type": parts.first().copied().unwrap_or(""),
                "views": parts.get(1).copied().unwrap_or("0"),
            })
        })
        .collect();
    Ok(Json(ApiResponse::ok(json!({
        "enabled": true,
        "page_types": page_types,
    }))))
}

/// GET /api/v1/admin/analytics/clickhouse/top-products — units and
/// revenue per product from the line-item mirror (real CH aggregation:
/// the Postgres path can't cheaply join across the full history).
#[derive(Debug, Deserialize)]
pub struct TopProductsQuery {
    pub days: Option<u32>,
    pub limit: Option<u32>,
}

pub async fn top_products(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<TopProductsQuery>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let Some(base) = ch_base(&state) else {
        return Ok(Json(ApiResponse::ok(json!({
            "enabled": false,
            "products": [],
        }))));
    };
    let days = q.days.unwrap_or(30).clamp(1, 365);
    let limit = q.limit.unwrap_or(10).clamp(1, 50);
    let database = state.config().clickhouse_database.clone();
    let client = reqwest::Client::new();
    let stmt = format!(
        "SELECT product_name, toDecimal64(sum(quantity), 0) AS units, \
                toDecimal64(sum(price * quantity), 2) AS revenue \
         FROM order_items_mirror FINAL \
         WHERE status IN ('paid', 'processing', 'shipped', 'delivered') \
           AND synced_at >= now() - INTERVAL {days} DAY \
         GROUP BY product_name ORDER BY revenue DESC LIMIT {limit}",
    );
    let raw = ch_query(&client, &base, &database, &stmt)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let products: Vec<Value> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let parts: Vec<&str> = l.split('\t').collect();
            json!({
                "product_name": parts.first().copied().unwrap_or(""),
                "units": parts.get(1).copied().unwrap_or("0"),
                "revenue": parts.get(2).copied().unwrap_or("0"),
            })
        })
        .collect();
    Ok(Json(ApiResponse::ok(json!({
        "enabled": true,
        "products": products,
    }))))
}

/// GET /api/v1/admin/analytics/clickhouse/revenue-by-day
pub async fn revenue_by_day(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<RevenueByDayQuery>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let Some(base) = ch_base(&state) else {
        return Ok(Json(ApiResponse::ok(json!({
            "enabled": false,
            "days": [],
        }))));
    };
    let days = q.days.unwrap_or(30).clamp(1, 365);
    let database = state.config().clickhouse_database.clone();
    let client = reqwest::Client::new();
    let stmt = format!(
        "SELECT toDate(created_at) AS day, toDecimal64(sum(total), 2) AS revenue, \
                count() AS orders \
         FROM orders_mirror FINAL \
         WHERE status IN ('paid', 'processing', 'shipped', 'delivered') \
           AND created_at >= now() - INTERVAL {days} DAY \
         GROUP BY day ORDER BY day",
    );
    let raw = ch_query(&client, &base, &database, &stmt)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let days_list: Vec<Value> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let parts: Vec<&str> = l.split('\t').collect();
            json!({
                "day": parts.first().copied().unwrap_or(""),
                "revenue": parts.get(1).copied().unwrap_or("0"),
                "orders": parts.get(2).copied().unwrap_or("0"),
            })
        })
        .collect();
    Ok(Json(ApiResponse::ok(
        json!({ "enabled": true, "days": days_list }),
    )))
}
