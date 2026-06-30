use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::Response;
use axum::http::header;
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::order_repo::{OrderFilters, OrderItemRow, OrderRow};
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

pub async fn list_orders(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(filters): Query<OrderFilters>,
) -> Result<Json<PaginatedResponse<OrderRow>>, CoreError> {
    let repo = state.order_repo();
    let page = filters.page.unwrap_or(1).max(1);
    let per_page = filters.per_page.unwrap_or(20).clamp(1, 100);
    let (orders, total) = repo.list(&filters).await?;
    let params = PaginationParams {
        page: Some(page),
        per_page: Some(per_page),
    };
    Ok(Json(PaginatedResponse::new(
        orders,
        total.cast_unsigned(),
        &params,
    )))
}

pub async fn get_order(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<OrderWithItems>>, CoreError> {
    let repo = state.order_repo();
    let order = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    let items = repo.get_items(id).await?;
    Ok(Json(ApiResponse::ok(OrderWithItems { order, items })))
}

pub async fn update_order_status(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateStatusRequest>,
) -> Result<Json<ApiResponse<OrderRow>>, CoreError> {
    let repo = state.order_repo();
    let order = repo.update_status(id, &body.status).await?;

    // Send notification emails based on status change
    if let Some(notifications) = state.notifications() {
        match body.status.as_str() {
            "shipped" => {
                if let Err(e) = notifications
                    .send_order_shipped(
                        id,
                        &order.email,
                        &order.first_name,
                        &order.order_number,
                        "Royal Mail",
                        "TRACKING-PENDING",
                        &state.config().public_base_url,
                    )
                    .await
                {
                    tracing::warn!(error = %e, order_id = %id, "Failed to enqueue shipped notification");
                }
            }
            "delivered" => {
                if let Err(e) = notifications
                    .send_order_delivered(id, &order.email, &order.first_name, &order.order_number)
                    .await
                {
                    tracing::warn!(error = %e, order_id = %id, "Failed to enqueue delivered notification");
                }
            }
            _ => {}
        }
    }

    Ok(Json(ApiResponse::ok(order)))
}

#[derive(Debug, Deserialize)]
pub struct ExportParams {
    pub status: Option<String>,
    pub from_date: Option<String>,
    pub to_date: Option<String>,
}

/// GET /api/v1/admin/orders/export - export orders as CSV
#[allow(clippy::too_many_lines)]
pub async fn export_orders(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ExportParams>,
) -> Result<Response<String>, CoreError> {
    let repo = state.order_repo();
    let orders = repo
        .export(
            params.status.as_deref(),
            params.from_date.as_deref(),
            params.to_date.as_deref(),
        )
        .await?;

    // Build CSV
    let mut csv = String::from("order_number,email,name,status,total,created_at\n");
    for order in &orders {
        let name = format!("{} {}", order.first_name, order.last_name)
            .trim()
            .to_string();
        let _ = writeln!(
            csv,
            "{},{},{},{},{},{}",
            escape_csv(&order.order_number),
            escape_csv(&order.email),
            escape_csv(&name),
            escape_csv(&order.status),
            order.total,
            order.created_at.format("%Y-%m-%d %H:%M:%S %z"),
        );
    }

    Response::builder()
        .header(header::CONTENT_TYPE, "text/csv; charset=utf-8")
        .header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"orders.csv\"",
        )
        .body(csv)
        .map_err(|e| CoreError::Internal(e.into()))
}

fn escape_csv(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

pub async fn order_invoice(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Response<String>, CoreError> {
    let repo = state.order_repo();
    let order = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    let items = repo.get_items(id).await?;

    let shipping_address = order
        .shipping_address
        .as_ref()
        .and_then(|v| v.get("line1").and_then(|l| l.as_str()).map(String::from))
        .unwrap_or_default();
    let city = order
        .shipping_address
        .as_ref()
        .and_then(|v| v.get("city").and_then(|c| c.as_str()))
        .unwrap_or("")
        .to_string();
    let postcode = order
        .shipping_address
        .as_ref()
        .and_then(|v| v.get("postcode").and_then(|p| p.as_str()))
        .unwrap_or("")
        .to_string();
    let country = order
        .shipping_address
        .as_ref()
        .and_then(|v| v.get("country").and_then(|c| c.as_str()))
        .unwrap_or("")
        .to_string();

    let mut rows = String::new();
    for item in &items {
        let subtotal = item.price * rust_decimal::Decimal::from(item.quantity);
        let _ = write!(
            rows,
            "<tr><td>{} / {}</td><td class='num'>{}</td><td class='num'>£{}</td><td class='num'>£{subtotal}</td></tr>",
            item.product_name, item.variant_name, item.quantity, item.price,
        );
    }

    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"><title>Invoice {inv}</title>
<style>
  body {{ font-family: sans-serif; max-width: 800px; margin: 2rem auto; color: #222; }}
  h1 {{ border-bottom: 2px solid #222; padding-bottom: .5rem; }}
  .meta {{ display: flex; justify-content: space-between; margin-bottom: 2rem; }}
  table {{ width: 100%; border-collapse: collapse; }}
  th, td {{ padding: .5rem; border-bottom: 1px solid #ddd; text-align: left; }}
  .num {{ text-align: right; }}
  .totals td {{ font-weight: bold; }}
  .status {{ padding: .25rem .5rem; border-radius: 4px; background: #eee; display: inline-block; }}
</style></head>
<body>
  <h1>Invoice {inv}</h1>
  <div class="meta">
    <div>
      <strong>Date:</strong> {date}<br>
      <strong>Order Status:</strong> <span class="status">{status}</span>
    </div>
    <div>
      <strong>Customer:</strong><br>
      {name}<br>
      {email}<br>
      {addr}<br>
      {city}{city_comma}{postcode}<br>
      {country}
    </div>
  </div>
  <table>
    <thead><tr><th>Product</th><th class="num">Qty</th><th class="num">Price</th><th class="num">Subtotal</th></tr></thead>
    <tbody>{rows}
      <tr class="totals"><td colspan="3">Shipping</td><td class="num">£{shipping}</td></tr>
      <tr class="totals"><td colspan="3">Total</td><td class="num">£{total}</td></tr>
    </tbody>
  </table>
</body></html>"#,
        inv = order.order_number,
        date = order.created_at.format("%Y-%m-%d %H:%M UTC"),
        status = order.status,
        name = format!("{} {}", order.first_name, order.last_name).trim(),
        email = order.email,
        addr = shipping_address,
        city_comma = if city.is_empty() { "" } else { ", " },
        shipping = order.shipping_cost,
        total = order.total,
    );

    Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(html)
        .map_err(|e| CoreError::Internal(e.into()))
}

pub async fn orders_by_email(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(email): Path<String>,
) -> Result<Json<ApiResponse<Vec<OrderRow>>>, CoreError> {
    let orders = state.order_repo().list_by_email(&email).await?;
    Ok(Json(ApiResponse::ok(orders)))
}

/// POST /api/v1/admin/orders/{id}/cancel - cancel an order
pub async fn cancel_order(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<CancelOrderResponse>>, CoreError> {
    let repo = state.order_repo();

    let order = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    let cancellable = order.status == "pending_payment" || order.status == "paid";
    if !cancellable {
        return Err(CoreError::BadRequest(format!(
            "Order cannot be cancelled: status is {}",
            order.status
        )));
    }

    let needs_refund = order.status == "paid";

    let updated = repo.cancel(id).await?;

    Ok(Json(ApiResponse::ok(CancelOrderResponse {
        order: updated,
        needs_refund,
    })))
}

#[derive(Debug, Serialize)]
pub struct CancelOrderResponse {
    pub order: OrderRow,
    pub needs_refund: bool,
}

#[derive(Debug, Serialize)]
pub struct OrderWithItems {
    pub order: OrderRow,
    pub items: Vec<OrderItemRow>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateStatusRequest {
    pub status: String,
}
