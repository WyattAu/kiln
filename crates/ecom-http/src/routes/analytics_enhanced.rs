use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;
use ecom_core::{ApiResponse, CoreError};

/// Statuses that represent realised (paid) revenue. Refunded orders are
/// excluded here because their value is netted out through `refunds`.
const PAID_STATUSES: &str = "'paid', 'processing', 'shipped', 'delivered'";

// ── Cohort Analysis ──────────────────────────────────────────────

/// Get cohort analysis data — customers grouped by the month of their
/// **first paid order** (not signup date). Cohort membership therefore
/// reflects actual purchasing behaviour.
pub async fn cohort_analysis(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let (from, to) = normalize_range(q.from_date, q.to_date, 365);

    let rows: Vec<(chrono::NaiveDate, i64, rust_decimal::Decimal)> = sqlx::query_as(
        &format!(
            "SELECT cohort_month, COUNT(*)::bigint AS customers, COALESCE(SUM(cohort_revenue), 0) AS revenue
             FROM (
                 SELECT o.email,
                        DATE(MIN(o.created_at)) AS cohort_month,
                        SUM(o.total) AS cohort_revenue
                 FROM orders o
                 WHERE o.status IN ({PAID_STATUSES})
                   AND o.created_at >= $1 AND o.created_at <= $2
                 GROUP BY o.email
             ) cohorts
             GROUP BY cohort_month
             ORDER BY cohort_month"
        ),
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let data: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(date, customers, revenue)| {
            serde_json::json!({
                "cohort_month": date.format("%Y-%m-%d").to_string(),
                "customers": customers,
                "revenue": revenue,
            })
        })
        .collect();

    Ok(Json(serde_json::json!({ "data": data })))
}

// ── Revenue by Channel ───────────────────────────────────────────

/// Get revenue breakdown by **acquisition channel** using the durable
/// order-attribution snapshot (`last_non_direct_channel`). Orders without
/// attribution fall back to Direct, never to payment method.
pub async fn revenue_by_channel(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let (from, to) = normalize_range(q.from_date, q.to_date, 30);

    let rows: Vec<(String, rust_decimal::Decimal, i64)> = sqlx::query_as(&format!(
        "SELECT COALESCE(NULLIF(oa.last_non_direct_channel, ''), 'Direct') AS channel,
                    COALESCE(SUM(o.total), 0) AS revenue,
                    COUNT(*)::bigint AS orders
             FROM orders o
             LEFT JOIN order_attribution oa ON oa.order_id = o.id
             WHERE o.status IN ({PAID_STATUSES})
               AND o.created_at >= $1 AND o.created_at <= $2
             GROUP BY 1
             ORDER BY revenue DESC"
    ))
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let data: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(channel, revenue, orders)| {
            serde_json::json!({
                "channel": channel,
                "revenue": revenue,
                "orders": orders,
            })
        })
        .collect();

    Ok(Json(serde_json::json!({ "data": data })))
}

// ── LTV Distribution ─────────────────────────────────────────────

/// Get customer lifetime value distribution — observed **net** LTV per
/// customer: paid-order revenue minus completed refunds, bucketed.
pub async fn ltv_distribution(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();

    let rows: Vec<(String, i64, rust_decimal::Decimal)> = sqlx::query_as(&format!(
        "WITH customer_ltv AS (
                 SELECT o.email,
                        SUM(o.total) AS gross,
                        COALESCE((
                            SELECT SUM(r.amount)
                            FROM refunds r
                            JOIN orders ro ON ro.id = r.order_id
                            WHERE ro.email = o.email AND r.status = 'completed'
                        ), 0) AS refunded
                 FROM orders o
                 WHERE o.status IN ({PAID_STATUSES})
                 GROUP BY o.email
             ),
             bucketed AS (
                 SELECT email, gross - refunded AS net_ltv FROM customer_ltv
             )
             SELECT
                 CASE
                     WHEN net_ltv <= 0 THEN 'No net value'
                     WHEN net_ltv < 50 THEN 'Under 50'
                     WHEN net_ltv < 100 THEN '50-100'
                     WHEN net_ltv < 250 THEN '100-250'
                     WHEN net_ltv < 500 THEN '250-500'
                     ELSE '500+'
                 END AS bucket,
                 COUNT(*)::bigint AS customers,
                 COALESCE(SUM(net_ltv), 0) AS revenue
             FROM bucketed
             GROUP BY bucket
             ORDER BY MIN(net_ltv)"
    ))
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let data: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(bucket, customers, revenue)| {
            serde_json::json!({
                "bucket": bucket,
                "customers": customers,
                "revenue": revenue,
            })
        })
        .collect();

    Ok(Json(serde_json::json!({ "data": data })))
}

// ── Revenue Forecasting ──────────────────────────────────────────

/// Revenue forecast based on trailing daily averages. Daily revenue is
/// zero-filled so missing days do not inflate the average, and only paid
/// orders count.
pub async fn revenue_forecast(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();

    let avg_daily: Option<rust_decimal::Decimal> = sqlx::query_scalar(&format!(
        "WITH days AS (
                 SELECT generate_series(
                     (now() - INTERVAL '30 days')::date,
                     now()::date,
                     INTERVAL '1 day'
                 )::date AS day
             ),
             daily AS (
                 SELECT DATE(created_at) AS day, SUM(total) AS daily_revenue
                 FROM orders
                 WHERE status IN ({PAID_STATUSES})
                   AND created_at >= now() - INTERVAL '30 days'
                 GROUP BY DATE(created_at)
             )
             SELECT AVG(COALESCE(d.daily_revenue, 0))
             FROM days LEFT JOIN daily d ON d.day = days.day"
    ))
    .fetch_optional(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let avg = avg_daily.unwrap_or(rust_decimal::Decimal::ZERO);
    let from_30 = rust_decimal::Decimal::from(30);
    let from_60 = rust_decimal::Decimal::from(60);
    let from_90 = rust_decimal::Decimal::from(90);

    Ok(Json(serde_json::json!({
        "avg_daily_revenue": avg,
        "forecast_30_days": avg * from_30,
        "forecast_60_days": avg * from_60,
        "forecast_90_days": avg * from_90,
        "confidence": "Based on 30-day trailing average of paid orders (zero-filled)",
    })))
}

// ── Anomaly Detection ────────────────────────────────────────────

/// Detect anomalies in paid-order volume (simple statistical approach).
#[allow(
    clippy::cast_precision_loss,
    reason = "statistical aggregates require f64"
)]
pub async fn anomaly_detection(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();

    let daily: Vec<(chrono::NaiveDate, i64)> = sqlx::query_as(&format!(
        "SELECT DATE(created_at) AS day, COUNT(*)::bigint AS orders
             FROM orders
             WHERE status IN ({PAID_STATUSES})
               AND created_at >= now() - INTERVAL '30 days'
             GROUP BY DATE(created_at)
             ORDER BY day"
    ))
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

// ── Acquisition ──────────────────────────────────────────────────

/// Acquisition overview: first-touch channels, sessions, and conversion.
pub async fn acquisition(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let (from, to) = normalize_range(q.from_date, q.to_date, 30);

    let channels: Vec<(String, i64, i64, rust_decimal::Decimal)> = sqlx::query_as(
        "SELECT COALESCE(NULLIF(t.channel, ''), 'Direct') AS channel,
                COUNT(DISTINCT t.session_id)::bigint AS sessions,
                COUNT(DISTINCT t.visitor_id)::bigint AS visitors,
                COALESCE(SUM(CASE WHEN t.touch_type = 'first_touch' THEN 1 ELSE 0 END), 0)
                    AS touchpoints
         FROM analytics_touchpoints t
         WHERE t.occurred_at >= $1 AND t.occurred_at <= $2
         GROUP BY 1
         ORDER BY sessions DESC",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let data: Vec<serde_json::Value> = channels
        .into_iter()
        .map(|(channel, sessions, visitors, touchpoints)| {
            serde_json::json!({
                "channel": channel,
                "sessions": sessions,
                "visitors": visitors,
                "touchpoints": touchpoints,
            })
        })
        .collect();

    Ok(Json(serde_json::json!({ "data": data })))
}

// ── Devices ──────────────────────────────────────────────────────

/// Device/browser breakdown from analytics sessions.
pub async fn devices(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let (from, to) = normalize_range(q.from_date, q.to_date, 30);

    let device_class: Vec<(String, i64)> = sqlx::query_as(
        "SELECT COALESCE(NULLIF(device_class, ''), 'unknown') AS bucket, COUNT(*)::bigint AS sessions
         FROM analytics_sessions
         WHERE started_at >= $1 AND started_at <= $2
         GROUP BY 1 ORDER BY sessions DESC",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let browsers: Vec<(String, i64)> = sqlx::query_as(
        "SELECT COALESCE(NULLIF(browser_family, ''), 'unknown') AS bucket, COUNT(*)::bigint AS sessions
         FROM analytics_sessions
         WHERE started_at >= $1 AND started_at <= $2
         GROUP BY 1 ORDER BY sessions DESC",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let os: Vec<(String, i64)> = sqlx::query_as(
        "SELECT COALESCE(NULLIF(os_family, ''), 'unknown') AS bucket, COUNT(*)::bigint AS sessions
         FROM analytics_sessions
         WHERE started_at >= $1 AND started_at <= $2
         GROUP BY 1 ORDER BY sessions DESC",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(serde_json::json!({
        "device_class": device_class
            .into_iter()
            .map(|(b, c)| serde_json::json!({ "bucket": b, "count": c }))
            .collect::<Vec<_>>(),
        "browsers": browsers
            .into_iter()
            .map(|(b, c)| serde_json::json!({ "bucket": b, "count": c }))
            .collect::<Vec<_>>(),
        "os": os
            .into_iter()
            .map(|(b, c)| serde_json::json!({ "bucket": b, "count": c }))
            .collect::<Vec<_>>(),
    })))
}

// ── Attribution ──────────────────────────────────────────────────

/// Order-level attribution summary: touchpoint counts and channel mix.
pub async fn attribution(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let (from, to) = normalize_range(q.from_date, q.to_date, 30);

    let mix: Vec<(String, i64, rust_decimal::Decimal)> = sqlx::query_as(&format!(
        "SELECT COALESCE(NULLIF(last_non_direct_channel, ''), 'Direct') AS channel,
                    COUNT(*)::bigint AS orders,
                    COALESCE(SUM(o.total), 0) AS revenue
             FROM order_attribution oa
             JOIN orders o ON o.id = oa.order_id
             WHERE o.status IN ({PAID_STATUSES}) AND o.created_at >= $1 AND o.created_at <= $2
             GROUP BY 1 ORDER BY revenue DESC"
    ))
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let touchpoint_dist: Vec<(i64, i64)> = sqlx::query_as(&format!(
        "SELECT touchpoint_count AS touches, COUNT(*)::bigint AS orders
             FROM order_attribution oa
             JOIN orders o ON o.id = oa.order_id
             WHERE o.status IN ({PAID_STATUSES}) AND o.created_at >= $1 AND o.created_at <= $2
             GROUP BY 1 ORDER BY 1"
    ))
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(serde_json::json!({
        "channel_mix": mix
            .into_iter()
            .map(|(c, orders, revenue)| serde_json::json!({ "channel": c, "orders": orders, "revenue": revenue }))
            .collect::<Vec<_>>(),
        "touchpoint_distribution": touchpoint_dist
            .into_iter()
            .map(|(t, c)| serde_json::json!({ "touchpoints": t, "orders": c }))
            .collect::<Vec<_>>(),
    })))
}

// ── Inventory ────────────────────────────────────────────────────

/// Inventory analytics: movements by type and per-variant net deltas.
pub async fn inventory(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let (from, to) = normalize_range(q.from_date, q.to_date, 30);

    let by_type: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT COALESCE(NULLIF(movement_type, ''), 'adjustment') AS movement_type,
                COUNT(*)::bigint AS movements,
                COALESCE(SUM(quantity_delta), 0)::bigint AS net_units
         FROM inventory_movements
         WHERE created_at >= $1 AND created_at <= $2
         GROUP BY 1 ORDER BY movements DESC",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let top_variants: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT p.name AS product, pv.name AS variant, COALESCE(SUM(im.quantity_delta), 0)::bigint AS net_units
         FROM inventory_movements im
         JOIN product_variants pv ON pv.id = im.product_variant_id
         JOIN products p ON p.id = pv.product_id
         WHERE im.created_at >= $1 AND im.created_at <= $2
         GROUP BY p.name, pv.name
         ORDER BY net_units ASC
         LIMIT 25",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(serde_json::json!({
        "movements_by_type": by_type
            .into_iter()
            .map(|(t, movements, net)| serde_json::json!({ "movement_type": t, "movements": movements, "net_units": net }))
            .collect::<Vec<_>>(),
        "top_moving_variants": top_variants
            .into_iter()
            .map(|(p, v, net)| serde_json::json!({ "product": p, "variant": v, "net_units": net }))
            .collect::<Vec<_>>(),
    })))
}

// ── Fulfillment ──────────────────────────────────────────────────

/// Fulfillment analytics: shipment status mix and average time-to-ship.
pub async fn fulfillment(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let (from, to) = normalize_range(q.from_date, q.to_date, 30);

    let by_status: Vec<(String, i64)> = sqlx::query_as(
        "SELECT status::text AS status, COUNT(*)::bigint AS shipments
         FROM shipments
         WHERE created_at >= $1 AND created_at <= $2
         GROUP BY 1 ORDER BY shipments DESC",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let avg_days: Option<f64> = sqlx::query_scalar(
        "SELECT AVG(EXTRACT(EPOCH FROM (s.created_at - o.created_at)) / 86400.0)::float8
         FROM shipments s
         JOIN orders o ON o.id = s.order_id
         WHERE s.created_at >= $1 AND s.created_at <= $2
           AND s.created_at >= o.created_at",
    )
    .bind(from)
    .bind(to)
    .fetch_optional(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(serde_json::json!({
        "shipments_by_status": by_status
            .into_iter()
            .map(|(s, c)| serde_json::json!({ "status": s, "count": c }))
            .collect::<Vec<_>>(),
        "avg_days_to_ship": avg_days,
    })))
}

// ── Shipping ─────────────────────────────────────────────────────

/// Shipping analytics: carrier mix, cost, and delivery status.
pub async fn shipping(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let (from, to) = normalize_range(q.from_date, q.to_date, 30);

    let by_carrier: Vec<(String, i64, rust_decimal::Decimal)> = sqlx::query_as(
        "SELECT carrier::text AS carrier, COUNT(*)::bigint AS shipments,
                COALESCE(SUM(o.shipping_cost), 0) AS shipping_revenue
         FROM shipments s
         JOIN orders o ON o.id = s.order_id
         WHERE s.created_at >= $1 AND s.created_at <= $2
         GROUP BY 1 ORDER BY shipments DESC",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(serde_json::json!({
        "carrier_mix": by_carrier
            .into_iter()
            .map(|(c, shipments, revenue)| serde_json::json!({ "carrier": c, "shipments": shipments, "shipping_revenue": revenue }))
            .collect::<Vec<_>>(),
    })))
}

// ── Taxes ────────────────────────────────────────────────────────

/// Tax analytics: collected tax by country and by tax type.
pub async fn taxes(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let (from, to) = normalize_range(q.from_date, q.to_date, 30);

    let by_country: Vec<(String, i64, rust_decimal::Decimal)> = sqlx::query_as(
        "SELECT COALESCE(NULLIF(country_code, ''), 'unknown') AS country,
                COUNT(*)::bigint AS lines,
                COALESCE(SUM(tax_amount), 0) AS tax_collected
         FROM order_tax_lines
         WHERE captured_at >= $1 AND captured_at <= $2
         GROUP BY 1 ORDER BY tax_collected DESC",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let by_type: Vec<(String, i64, rust_decimal::Decimal)> = sqlx::query_as(
        "SELECT tax_type, COUNT(*)::bigint AS lines, COALESCE(SUM(tax_amount), 0) AS tax_collected
         FROM order_tax_lines
         WHERE captured_at >= $1 AND captured_at <= $2
         GROUP BY 1 ORDER BY tax_collected DESC",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(serde_json::json!({
        "by_country": by_country
            .into_iter()
            .map(|(c, lines, tax)| serde_json::json!({ "country": c, "lines": lines, "tax_collected": tax }))
            .collect::<Vec<_>>(),
        "by_type": by_type
            .into_iter()
            .map(|(t, lines, tax)| serde_json::json!({ "tax_type": t, "lines": lines, "tax_collected": tax }))
            .collect::<Vec<_>>(),
    })))
}

// ── Refunds ──────────────────────────────────────────────────────

/// Refund analytics: refund volume, value, and status mix.
pub async fn refunds(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();
    let (from, to) = normalize_range(q.from_date, q.to_date, 30);

    let by_status: Vec<(String, i64, rust_decimal::Decimal)> = sqlx::query_as(
        "SELECT status::text AS status, COUNT(*)::bigint AS refunds, COALESCE(SUM(amount), 0) AS amount
         FROM refunds
         WHERE created_at >= $1 AND created_at <= $2
         GROUP BY 1 ORDER BY amount DESC",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(serde_json::json!({
        "refunds_by_status": by_status
            .into_iter()
            .map(|(s, count, amount)| serde_json::json!({ "status": s, "refunds": count, "amount": amount }))
            .collect::<Vec<_>>(),
    })))
}

// ── RFM ──────────────────────────────────────────────────────────

/// Latest RFM segment distribution from the scored snapshot.
pub async fn rfm(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();

    let segments: Vec<(String, i64, rust_decimal::Decimal)> = sqlx::query_as(
        "SELECT segment, COUNT(*)::bigint AS customers, COALESCE(SUM(monetary_net_revenue), 0) AS revenue
         FROM rfm_scores
         WHERE (customer_key, window_end, model_version) IN (
             SELECT customer_key, MAX(window_end), model_version
             FROM rfm_scores
             GROUP BY customer_key, model_version
         )
         GROUP BY segment
         ORDER BY revenue DESC",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let latest: Option<(chrono::NaiveDate, String, i64)> = sqlx::query_as(
        "SELECT window_end, model_version, COUNT(*)::bigint
         FROM rfm_scores
         GROUP BY window_end, model_version
         ORDER BY window_end DESC, model_version DESC
         LIMIT 1",
    )
    .fetch_optional(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(serde_json::json!({
        "segments": segments
            .into_iter()
            .map(|(s, customers, revenue)| serde_json::json!({ "segment": s, "customers": customers, "revenue": revenue }))
            .collect::<Vec<_>>(),
        "snapshot": latest.map(|(end, version, count)| serde_json::json!({
            "window_end": end.format("%Y-%m-%d").to_string(),
            "model_version": version,
            "customers": count,
        })),
    })))
}

// ── Predicted LTV ────────────────────────────────────────────────

/// Latest predicted-LTV distribution from the model output table.
pub async fn predicted_ltv(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, CoreError> {
    let pool = state.pool();

    let buckets: Vec<(String, i64, rust_decimal::Decimal)> = sqlx::query_as(
        "WITH latest AS (
             SELECT customer_key, model_name, MAX(model_version) AS model_version
             FROM ltv_predictions
             GROUP BY customer_key, model_name
         )
         SELECT
             CASE
                 WHEN predicted_revenue <= 0 THEN 'No predicted value'
                 WHEN predicted_revenue < 50 THEN 'Under 50'
                 WHEN predicted_revenue < 100 THEN '50-100'
                 WHEN predicted_revenue < 250 THEN '100-250'
                 WHEN predicted_revenue < 500 THEN '250-500'
                 ELSE '500+'
             END AS bucket,
             COUNT(*)::bigint AS customers,
             COALESCE(SUM(predicted_revenue), 0) AS predicted_revenue
         FROM ltv_predictions p
         JOIN latest l ON l.customer_key = p.customer_key
                      AND l.model_name = p.model_name
                      AND l.model_version = p.model_version
         WHERE p.horizon_days = 365
         GROUP BY bucket
         ORDER BY MIN(p.predicted_revenue)",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(serde_json::json!({
        "predicted_ltv_buckets": buckets
            .into_iter()
            .map(|(b, customers, revenue)| serde_json::json!({ "bucket": b, "customers": customers, "predicted_revenue": revenue }))
            .collect::<Vec<_>>(),
    })))
}

// ── Query Types ──────────────────────────────────────────────────

#[derive(Deserialize, Default)]
pub struct DateRangeQuery {
    pub from_date: Option<chrono::DateTime<chrono::Utc>>,
    pub to_date: Option<chrono::DateTime<chrono::Utc>>,
}

/// Normalise a date range: fill defaults and guard against inverted bounds.
fn normalize_range(
    from: Option<chrono::DateTime<chrono::Utc>>,
    to: Option<chrono::DateTime<chrono::Utc>>,
    default_days: i64,
) -> (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>) {
    let now = chrono::Utc::now();
    let from = from.unwrap_or_else(|| now - chrono::Duration::days(default_days));
    let to = to.unwrap_or(now);
    if from > to { (to, from) } else { (from, to) }
}

/// GET /api/v1/admin/analytics/utm-attribution — revenue per UTM
/// campaign. Joins checkout_sessions (utm_campaign) to converted
/// orders; paid orders only. Connects marketing campaigns to real
/// revenue — the metric merchants always ask for.
#[utoipa::path(
    get,
    path = "/api/v1/admin/analytics/utm-attribution",
    tag = "analytics",
    responses(
        (status = 200, description = "Revenue per UTM campaign"),
        (status = 401, description = "Unauthorized"),
    )
)]
#[allow(clippy::unused_async)]
pub async fn utm_attribution(
    State(state): State<AppState>,
    _auth: crate::middleware::auth::RequireAdmin,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let rows: Vec<(Option<String>, i64, i64, rust_decimal::Decimal)> = sqlx::query_as(
        r#"SELECT cs.utm_campaign,
                  count(DISTINCT cs.id) AS sessions,
                  count(DISTINCT cs.converted_order_id) AS conversions,
                  COALESCE(SUM(o.total), 0) AS revenue
             FROM checkout_sessions cs
             LEFT JOIN orders o
               ON o.id = cs.converted_order_id
              AND o.status IN ('paid','processing','shipped','delivered')
            WHERE cs.utm_campaign IS NOT NULL AND cs.utm_campaign != ''
            GROUP BY cs.utm_campaign
            ORDER BY revenue DESC
            LIMIT 20"#,
    )
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let campaigns: Vec<serde_json::Value> = rows
        .iter()
        .map(|(campaign, sessions, conversions, revenue)| {
            serde_json::json!({
                "campaign": campaign,
                "sessions": sessions,
                "conversions": conversions,
                "revenue": revenue.to_string(),
            })
        })
        .collect();

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "campaigns": campaigns,
    }))))
}
