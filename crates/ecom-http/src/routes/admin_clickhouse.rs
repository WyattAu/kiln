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

/// GET /api/v1/admin/analytics/clickhouse/cohorts — first-purchase
/// cohorts with repeat-purchase retention (month offsets), computed
/// in CH from the orders mirror. CH slice 4: the query joins the full
/// history on the pseudonymized customer key - not feasible on PG
/// row-level aggregates at this granularity.
pub async fn cohorts(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let Some(base) = ch_base(&state) else {
        return Ok(Json(ApiResponse::ok(json!({
            "enabled": false,
            "cohorts": [],
        }))));
    };
    let database = state.config().clickhouse_database.clone();
    let client = reqwest::Client::new();
    let stmt = "\
        WITH first_orders AS ( \
            SELECT customer_key, min(toStartOfMonth(created_at)) AS first_month \
            FROM orders_mirror FINAL \
            WHERE customer_key != '' AND status NOT IN ('cancelled', 'refunded', 'pending', 'failed') \
            GROUP BY customer_key \
        ) \
        SELECT toString(first_month) AS cohort_month, \
               dateDiff('month', first_month, toStartOfMonth(o.created_at)) AS month_offset, \
               uniqExact(o.customer_key) AS active_customers \
        FROM orders_mirror AS o \
        INNER JOIN first_orders AS f ON o.customer_key = f.customer_key \
        WHERE o.customer_key != '' AND o.status NOT IN ('cancelled', 'refunded', 'pending', 'failed') \
        GROUP BY first_month, month_offset \
        ORDER BY first_month, month_offset \
        FORMAT TSV";
    let raw = ch_query(&client, &base, &database, stmt)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    // Fold the (cohort_month, offset, active) rows into per-cohort
    // retention vectors.
    let mut order: Vec<String> = Vec::new();
    let mut by_cohort: std::collections::BTreeMap<String, Vec<Value>> =
        std::collections::BTreeMap::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split('\t').collect();
        let cohort = parts.first().copied().unwrap_or("").to_string();
        let offset = parts.get(1).copied().unwrap_or("0");
        let active = parts.get(2).copied().unwrap_or("0");
        if !order.contains(&cohort) {
            order.push(cohort.clone());
        }
        by_cohort.entry(cohort).or_default().push(json!({
            "month_offset": offset.parse::<u32>().unwrap_or(0),
            "active": active.parse::<u64>().unwrap_or(0),
        }));
    }
    let cohorts: Vec<Value> = order
        .into_iter()
        .map(|c| {
            let retention = by_cohort.get(&c).cloned().unwrap_or_default();
            let customers = retention
                .first()
                .and_then(|r| r["active"].as_u64())
                .unwrap_or(0);
            json!({
                "cohort_month": c,
                "customers": customers,
                "retention": retention,
            })
        })
        .collect();
    Ok(Json(ApiResponse::ok(json!({
        "enabled": true,
        "cohorts": cohorts,
    }))))
}
