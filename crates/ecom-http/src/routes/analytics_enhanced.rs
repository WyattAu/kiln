use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;
use ecom_core::CoreError;

// ── Cohort Analysis ──────────────────────────────────────────────

/// Get cohort analysis data — customers grouped by signup month.
pub async fn cohort_analysis(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let from = q
        .from_date
        .unwrap_or_else(|| chrono::Utc::now() - chrono::Duration::days(365));
    let to = q.to_date.unwrap_or_else(chrono::Utc::now);

    let rows: Vec<(chrono::NaiveDate, i64)> = sqlx::query_as(
        "SELECT DATE(created_at) as cohort_month, COUNT(*)::bigint as users
         FROM users
         WHERE created_at >= $1 AND created_at <= $2
         GROUP BY DATE(created_at)
         ORDER BY cohort_month",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let data: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(date, count)| {
            serde_json::json!({
                "cohort_month": date.format("%Y-%m-%d").to_string(),
                "users": count,
            })
        })
        .collect();

    Ok(Json(serde_json::json!({ "data": data })))
}

// ── Revenue by Channel ───────────────────────────────────────────

/// Get revenue breakdown by payment method (proxy for channel).
pub async fn revenue_by_channel(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let from = q
        .from_date
        .unwrap_or_else(|| chrono::Utc::now() - chrono::Duration::days(30));
    let to = q.to_date.unwrap_or_else(chrono::Utc::now);

    let rows: Vec<(String, rust_decimal::Decimal, i64)> = sqlx::query_as(
        "SELECT payment_method, COALESCE(SUM(total), 0) as revenue, COUNT(*)::bigint as orders
         FROM orders
         WHERE created_at >= $1 AND created_at <= $2 AND status != 'cancelled'
         GROUP BY payment_method
         ORDER BY revenue DESC",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let data: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(method, revenue, orders)| {
            serde_json::json!({
                "channel": method,
                "revenue": revenue,
                "orders": orders,
            })
        })
        .collect();

    Ok(Json(serde_json::json!({ "data": data })))
}

// ── LTV Distribution ─────────────────────────────────────────────

/// Get customer lifetime value distribution (buckets).
pub async fn ltv_distribution(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();

    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT
            CASE
                WHEN total_spend = 0 THEN 'No orders'
                WHEN total_spend < 50 THEN 'Under 50'
                WHEN total_spend < 100 THEN '50-100'
                WHEN total_spend < 250 THEN '100-250'
                WHEN total_spend < 500 THEN '250-500'
                ELSE '500+'
            END as bucket,
            COUNT(*)::bigint as customer_count
         FROM customer_metadata
         GROUP BY bucket
         ORDER BY MIN(total_spend)",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let data: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(bucket, count)| {
            serde_json::json!({
                "bucket": bucket,
                "customers": count,
            })
        })
        .collect();

    Ok(Json(serde_json::json!({ "data": data })))
}

// ── Revenue Forecasting ──────────────────────────────────────────

/// Simple revenue forecast based on 30-day average.
pub async fn revenue_forecast(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();

    // Get 30-day average daily revenue
    let avg_daily: Option<rust_decimal::Decimal> = sqlx::query_scalar(
        "SELECT AVG(daily_revenue) FROM (
            SELECT DATE(created_at) as day, SUM(total) as daily_revenue
            FROM orders
            WHERE created_at >= now() - INTERVAL '30 days' AND status != 'cancelled'
            GROUP BY DATE(created_at)
        ) sub",
    )
    .fetch_optional(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let avg = avg_daily.unwrap_or(rust_decimal::Decimal::ZERO);

    let forecast_30 = avg * rust_decimal::Decimal::from(30);
    let forecast_60 = avg * rust_decimal::Decimal::from(60);
    let forecast_90 = avg * rust_decimal::Decimal::from(90);

    Ok(Json(serde_json::json!({
        "avg_daily_revenue": avg,
        "forecast_30_days": forecast_30,
        "forecast_60_days": forecast_60,
        "forecast_90_days": forecast_90,
        "confidence": "Based on 30-day trailing average",
    })))
}

// ── Anomaly Detection ────────────────────────────────────────────

/// Detect anomalies in order volume (simple statistical approach).
#[allow(
    clippy::cast_precision_loss,
    reason = "statistical aggregates require f64"
)]
pub async fn anomaly_detection(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();

    // Get daily order counts for last 30 days
    let daily: Vec<(chrono::NaiveDate, i64)> = sqlx::query_as(
        "SELECT DATE(created_at) as day, COUNT(*)::bigint as orders
         FROM orders
         WHERE created_at >= now() - INTERVAL '30 days'
         GROUP BY DATE(created_at)
         ORDER BY day",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    if daily.is_empty() {
        return Ok(Json(serde_json::json!({
            "anomalies": [],
            "message": "Insufficient data for anomaly detection",
        })));
    }

    let values: Vec<i64> = daily.iter().map(|(_, count)| *count).collect();
    let mean = values.iter().sum::<i64>() as f64 / values.len() as f64;
    let variance = values
        .iter()
        .map(|v| (*v as f64 - mean).powi(2))
        .sum::<f64>()
        / values.len() as f64;
    let std_dev = variance.sqrt();

    // Flag days that are more than 2 standard deviations from mean
    let anomalies: Vec<serde_json::Value> = daily
        .iter()
        .filter(|(_, count)| {
            let z_score = (*count as f64 - mean).abs() / std_dev;
            z_score > 2.0
        })
        .map(|(date, count)| {
            let z_score = (*count as f64 - mean) / std_dev;
            serde_json::json!({
                "date": date.format("%Y-%m-%d").to_string(),
                "orders": count,
                "z_score": format!("{:.2}", z_score),
                "mean": format!("{:.1}", mean),
                "type": if z_score > 0.0 { "spike" } else { "dip" },
            })
        })
        .collect();

    Ok(Json(serde_json::json!({
        "anomalies": anomalies,
        "stats": {
            "mean": format!("{:.1}", mean),
            "std_dev": format!("{:.1}", std_dev),
            "data_points": values.len(),
        },
    })))
}

// ── Query Types ──────────────────────────────────────────────────

#[derive(Deserialize, Default)]
pub struct DateRangeQuery {
    pub from_date: Option<chrono::DateTime<chrono::Utc>>,
    pub to_date: Option<chrono::DateTime<chrono::Utc>>,
}
