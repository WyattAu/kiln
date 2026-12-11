use std::fmt::Write;

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;
use ecom_core::CoreError;

/// Escape a value for CSV output.
fn escape_csv(val: &str) -> String {
    if val.contains(',') || val.contains('"') || val.contains('\n') {
        format!("\"{}\"", val.replace('"', "\"\""))
    } else {
        val.to_string()
    }
}

/// Export all products as CSV.
pub async fn export_products(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Response, CoreError> {
    let repo = state.product_repo();
    let (products, _) = repo
        .list_all(10000, 0)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    let mut csv =
        String::from("name,slug,category,min_price,is_active,popularity_rank,created_at\n");
    for p in &products {
        let _ = writeln!(
            csv,
            "{},{},{},{},{},{},{}",
            escape_csv(&p.name),
            escape_csv(&p.slug),
            escape_csv(&p.category),
            p.min_price,
            p.is_active,
            p.popularity_rank.unwrap_or(0),
            p.created_at.format("%Y-%m-%d %H:%M:%S %z"),
        );
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(
        axum::http::header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"products.csv\""),
    );

    Ok((headers, csv).into_response())
}

/// Export all customers as CSV.
pub async fn export_customers(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Response, CoreError> {
    let filter = ecom_db::repositories::customer_repo::CustomerFilter::default();
    let (customers, _) = state
        .customer_repo()
        .list(10000, 0, &filter)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    let mut csv = String::from(
        "email,first_name,last_name,total_orders,total_spend,last_order_at,created_at\n",
    );
    for c in &customers {
        let last_order = c
            .last_order_at
            .map(|d| d.format("%Y-%m-%d %H:%M:%S %z").to_string())
            .unwrap_or_default();
        let _ = writeln!(
            csv,
            "{},{},{},{},{},{},{}",
            escape_csv(&c.email),
            escape_csv(&c.first_name),
            escape_csv(&c.last_name),
            c.total_orders,
            c.total_spend,
            last_order,
            c.created_at.format("%Y-%m-%d %H:%M:%S %z"),
        );
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(
        axum::http::header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"customers.csv\""),
    );

    Ok((headers, csv).into_response())
}
