use axum::Json;
use axum::extract::{Query, State};
use ecom_core::{ApiResponse, CoreError};
use serde::Deserialize;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct PeriodQuery {
    pub period: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct FunnelQuery {
    pub days: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct ForecastQuery {
    pub product_variant_id: Option<String>,
    pub days_ahead: Option<i32>,
}

/// Shared `exclude_test` query param for order-derived analytics endpoints.
/// When true, internal/test orders (email-domain based) are omitted so admin
/// KPIs match the "HIDE TEST" view of the listings.
#[derive(Debug, Default, Deserialize)]
pub struct ExcludeTestQuery {
    #[serde(default)]
    pub exclude_test: Option<bool>,
}

pub async fn revenue(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    if let Err(e) = repo.refresh_revenue_daily().await {
        tracing::warn!("mv_revenue_daily refresh failed — serving possibly stale data: {e}");
    }
    let rows = repo.daily_revenue(30).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({"daily": rows}))))
}

pub async fn conversion_funnel(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    let (viewed, added_to_cart, checkout, completed) = repo.conversion_funnel().await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "funnel": {
            "viewed": viewed,
            "added_to_cart": added_to_cart,
            "checkout": checkout,
            "completed": completed,
        }
    }))))
}

pub async fn customer_metrics(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    let (total_customers, repeat_customers, avg_order_value, total_revenue) =
        repo.customer_metrics().await?;

    let repeat_rate = if total_customers > 0 {
        #[allow(clippy::cast_precision_loss)]
        {
            (repeat_customers as f64 / total_customers as f64) * 100.0
        }
    } else {
        0.0
    };

    let avg_ltv = if total_customers > 0 {
        let revenue = total_revenue.unwrap_or_default();
        let customers = rust_decimal::Decimal::from(total_customers);
        revenue / customers
    } else {
        rust_decimal::Decimal::ZERO
    };

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "total_customers": total_customers,
        "repeat_customers": repeat_customers,
        "repeat_rate": (repeat_rate * 100.0).round() / 100.0,
        "avg_order_value": avg_order_value.unwrap_or_default(),
        "avg_customer_value": avg_ltv,
    }))))
}

pub async fn product_performance(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    let rows = repo.product_performance().await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({"products": rows}))))
}

pub async fn realtime(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ExcludeTestQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    let exclude_test = params.exclude_test.unwrap_or(false);
    let (recent_orders, active_users) = repo.realtime_data().await?;
    let (active_carts, pending_payments, orders_today, revenue_today) =
        repo.get_realtime_metrics(exclude_test).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "active_users": active_users,
        "recent_orders": recent_orders,
        "active_carts": active_carts,
        "pending_payments": pending_payments,
        "orders_today": orders_today,
        "revenue_today": revenue_today,
    }))))
}

pub async fn revenue_chart(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<PeriodQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    let period = params.period.as_deref().unwrap_or("daily");
    let rows = repo.get_revenue_chart_data(period).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "period": period,
        "data": rows.into_iter().map(|(p, r, c, a)| serde_json::json!({
            "period": p, "revenue": r, "order_count": c, "avg_order_value": a
        })).collect::<Vec<_>>(),
    }))))
}

pub async fn conversion_funnel_enhanced(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<FunnelQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    let days = params.days.unwrap_or(30);
    let (viewed, added_to_cart, checkout, completed, conversion_rate) =
        repo.get_conversion_funnel_enhanced(days).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "period_days": days,
        "funnel": {
            "viewed": viewed,
            "added_to_cart": added_to_cart,
            "checkout": checkout,
            "completed": completed,
            "conversion_rate": (conversion_rate * 100.0).round() / 100.0,
        }
    }))))
}

pub async fn refresh_views(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    repo.refresh_materialized_views().await?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({"status": "refreshed"}),
    )))
}

pub async fn forecast(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    if let Err(e) = repo.refresh_sales_velocity().await {
        tracing::warn!("mv_sales_velocity refresh failed — serving possibly stale data: {e}");
    }
    let rows = repo.forecast_data().await.unwrap_or_default();

    let forecast_items: Vec<serde_json::Value> = rows
        .into_iter()
        .map(
            |(
                product_name,
                variant_name,
                _variant_id,
                daily_velocity,
                current_stock,
                days_until_stockout,
            )| {
                let days_f64 =
                    days_until_stockout.map(|d| d.to_string().parse::<f64>().unwrap_or(0.0));
                let stock_status = match days_f64 {
                    Some(d) if d < 7.0 => "critical",
                    Some(d) if d < 30.0 => "warning",
                    Some(d) if d < 90.0 => "normal",
                    Some(_) => "healthy",
                    None => "no_sales",
                };
                let reorder_qty = if daily_velocity > rust_decimal::Decimal::ZERO {
                    let qty = daily_velocity * rust_decimal::Decimal::from(30);
                    Some(qty)
                } else {
                    None
                };

                serde_json::json!({
                    "product_name": product_name,
                    "variant_name": variant_name,
                    "daily_velocity": daily_velocity,
                    "current_stock": current_stock,
                    "days_until_stockout": days_until_stockout,
                    "stock_status": stock_status,
                    "suggested_reorder_qty": reorder_qty,
                })
            },
        )
        .collect();

    Ok(Json(ApiResponse::ok(
        serde_json::json!({"forecast": forecast_items}),
    )))
}

pub async fn forecast_demand(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ForecastQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    let variant_id_str = params
        .product_variant_id
        .ok_or_else(|| CoreError::BadRequest("product_variant_id is required".into()))?;
    let variant_id: uuid::Uuid = variant_id_str
        .parse()
        .map_err(|_| CoreError::BadRequest("Invalid product_variant_id".into()))?;
    let days_ahead = params.days_ahead.unwrap_or(30).min(365);

    let forecast = repo.generate_forecast(variant_id, days_ahead).await?;
    let (actual_sales, mape) = repo.get_forecast_accuracy(variant_id).await?;

    let forecast_data: Vec<serde_json::Value> = forecast
        .into_iter()
        .map(|(date, predicted, ci_low, ci_high)| {
            serde_json::json!({
                "date": date,
                "predicted_demand": predicted,
                "confidence_low": ci_low,
                "confidence_high": ci_high,
            })
        })
        .collect();

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "product_variant_id": variant_id,
        "days_ahead": days_ahead,
        "accuracy": {
            "actual_sales_30d": actual_sales,
            "mean_absolute_percentage_error": mape,
        },
        "forecast": forecast_data,
    }))))
}

pub async fn low_stock_forecasts(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    let rows = repo.get_low_stock_forecasts().await.unwrap_or_default();

    let items: Vec<serde_json::Value> = rows
        .into_iter()
        .map(
            |(variant_id, product_name, variant_name, stock, velocity, days)| {
                serde_json::json!({
                    "variant_id": variant_id,
                    "product_name": product_name,
                    "variant_name": variant_name,
                    "current_stock": stock,
                    "daily_velocity": velocity,
                    "days_until_stockout": days,
                })
            },
        )
        .collect();

    Ok(Json(ApiResponse::ok(
        serde_json::json!({"low_stock": items, "count": items.len()}),
    )))
}

pub async fn summary(
    auth: crate::middleware::auth::VendorScope,
    State(state): State<AppState>,
    Query(params): Query<ExcludeTestQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    let exclude_test = if auth.0.is_some() {
        true
    } else {
        params.exclude_test.unwrap_or(false)
    };
    let (total_orders, total_revenue, total_products, pending_payments) =
        repo.summary(exclude_test, auth.0).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "total_orders": total_orders,
        "total_revenue": total_revenue,
        "total_products": total_products,
        "pending_payments": pending_payments,
    }))))
}

pub async fn orders_by_status(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ExcludeTestQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    let exclude_test = params.exclude_test.unwrap_or(false);
    let rows = repo.orders_by_status(exclude_test).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({"statuses": rows}))))
}

pub async fn top_products(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    if let Err(e) = repo.refresh_top_products().await {
        tracing::warn!("mv_top_products refresh failed — serving possibly stale data: {e}");
    }
    let rows = repo.top_products().await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({"products": rows}))))
}

pub async fn chart_data(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ExcludeTestQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.analytics_repo();
    let exclude_test = params.exclude_test.unwrap_or(false);
    if let Err(e) = repo.refresh_revenue_daily().await {
        tracing::warn!("mv_revenue_daily refresh failed — serving possibly stale data: {e}");
    }

    let revenue_rows = repo.daily_revenue(365).await?;

    let mut monthly_revenue: Vec<(String, rust_decimal::Decimal)> = Vec::new();
    let mut current_month: Option<(String, rust_decimal::Decimal)> = None;

    for row in revenue_rows.iter().rev() {
        let month_key = row.0.format("%Y-%m").to_string();
        let _month_label = row.0.format("%b").to_string();
        match &current_month {
            Some((key, _)) if key == &month_key => {
                if let Some(ref mut entry) = current_month {
                    entry.1 += row.2;
                }
            }
            _ => {
                if let Some(entry) = current_month.take() {
                    monthly_revenue.push(entry);
                }
                current_month = Some((month_key, row.2));
            }
        }
    }
    if let Some(entry) = current_month.take() {
        monthly_revenue.push(entry);
    }

    let last_12: Vec<_> = monthly_revenue.into_iter().rev().take(12).rev().collect();
    let revenue_labels: Vec<String> = last_12.iter().map(|(m, _)| m.clone()).collect();
    let revenue_data: Vec<rust_decimal::Decimal> = last_12.iter().map(|(_, v)| *v).collect();

    let status_rows = repo.current_month_status_breakdown(exclude_test).await?;

    let status_colors: Vec<(&str, &str)> = vec![
        ("paid", "#22c55e"),
        ("pending_payment", "#eab308"),
        ("pending", "#f59e0b"),
        ("processing", "#3b82f6"),
        ("shipped", "#6366f1"),
        ("delivered", "#10b981"),
        ("cancelled", "#ef4444"),
        ("refunded", "#9ca3af"),
        ("expired", "#6b7280"),
        ("failed", "#dc2626"),
    ];

    let orders_labels: Vec<String> = status_rows.iter().map(|(s, _)| format_status(s)).collect();
    let orders_data: Vec<i64> = status_rows.iter().map(|(_, c)| *c).collect();
    let orders_colors: Vec<String> = status_rows
        .iter()
        .map(|(s, _)| {
            status_colors
                .iter()
                .find(|(key, _)| key == s)
                .map_or_else(|| "#6b7280".to_string(), |(_, c)| c.to_string())
        })
        .collect();

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "revenue_chart": {
            "labels": revenue_labels,
            "data": revenue_data,
        },
        "orders_by_status": {
            "labels": orders_labels,
            "data": orders_data,
            "colors": orders_colors,
        }
    }))))
}

fn format_status(status: &str) -> String {
    status
        .replace('_', " ")
        .split_whitespace()
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or_else(String::new, |f| {
                f.to_uppercase().collect::<String>() + c.as_str()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}
