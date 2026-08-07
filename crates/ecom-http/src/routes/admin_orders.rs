use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::Response;
use axum::http::header;
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::order_repo::{OrderFilters, OrderItemRow, OrderRepo, OrderRow};
use ecom_worker::assemble_invoice_data;
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;
use crate::state::config_to_brand_info;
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

    // Validate state transition.
    let current = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    let valid_transitions = match current.status.as_str() {
        "pending_payment" => &["paid", "cancelled"][..],
        "paid" => &["processing", "shipped", "cancelled", "refunded"][..],
        "processing" => &["shipped", "cancelled"][..],
        "shipped" => &["delivered"][..],
        "delivered" => &["refunded"][..],
        "cancelled" | "refunded" => &[][..],
        _ => &[
            "paid",
            "processing",
            "shipped",
            "delivered",
            "cancelled",
            "refunded",
        ][..],
    };

    if !valid_transitions.contains(&body.status.as_str()) {
        return Err(CoreError::BadRequest(format!(
            "Invalid status transition: {} -> {}",
            current.status, body.status
        )));
    }

    // If cancelling, restore stock.
    if body.status == "cancelled"
        && current.status != "cancelled"
        && let Err(e) = state.stock_service().restore_stock(id).await
    {
        tracing::warn!(error = %e, order_id = %id, "Failed to restore stock on status change to cancelled");
    }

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
                        &order.locale,
                    )
                    .await
                {
                    tracing::warn!(error = %e, order_id = %id, "Failed to enqueue shipped notification");
                }
            }
            "delivered" => {
                if let Err(e) = notifications
                    .send_order_delivered(
                        id,
                        &order.email,
                        &order.first_name,
                        &order.order_number,
                        &order.locale,
                    )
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

    let sa = order.shipping_address.as_ref();
    let field = |k: &str| {
        sa.and_then(|v| v.get(k))
            .and_then(|x| x.as_str())
            .unwrap_or("")
    };
    let shipping_address = field("line1").to_string();
    let city = field("city").to_string();
    let postcode = field("postcode").to_string();
    let country = field("country").to_string();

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
      {insurance_row}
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
        insurance_row = if order.insurance_enabled {
            format!(
                r#"<tr class="totals"><td colspan="3">Shipping Insurance</td><td class="num">£{}</td></tr>"#,
                order.insurance_fee
            )
        } else {
            String::new()
        },
        total = order.total,
    );

    Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(html)
        .map_err(|e| CoreError::Internal(e.into()))
}

/// GET /api/v1/admin/orders/{id}/invoice/pdf - branded PDF invoice download.
///
/// Generates a tax/VAT-compliant PDF on demand using the brand context derived
/// from configuration. If the order already has an allocated `invoice_number`
/// it is reused; otherwise a transient number is derived from the order id so
/// the PDF is always self-consistent.
pub async fn order_invoice_pdf(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Response<Body>, CoreError> {
    let repo = OrderRepo::new(state.pool().clone());
    let order = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    let items = repo.get_items(id).await?;

    // Prefer a previously-allocated invoice number; fall back to a deterministic
    // transient label so the generated PDF always carries a stable identifier.
    let invoice_number = repo
        .invoice_number_for(id)
        .await?
        .unwrap_or_else(|| format!("INV-DRAFT-{}", order.order_number));

    let brand = config_to_brand_info(state.config());
    let invoice_data = assemble_invoice_data(&invoice_number, &order, &items, &brand);

    let pdf_bytes = ecom_worker::invoice_generator::generate_invoice_pdf(&invoice_data)
        .map_err(CoreError::Internal)?;

    Response::builder()
        .header(header::CONTENT_TYPE, "application/pdf")
        .header(
            header::CONTENT_DISPOSITION,
            format!("inline; filename=\"{}.pdf\"", invoice_data.invoice_number),
        )
        .header(header::CACHE_CONTROL, "private, max-age=60")
        .body(Body::from(pdf_bytes))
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

    // Restore reserved stock.
    if let Err(e) = state.stock_service().restore_stock(id).await {
        tracing::warn!(error = %e, order_id = %id, "Failed to restore stock on cancellation");
    }

    // Send cancellation notification via email sender (no dedicated template —
    // use the subscription_cancelled template as a generic cancellation email).
    if let Some(sender) = state.email_sender() {
        let subject = format!("Order Cancelled - {}", updated.order_number);
        let html = format!(
            "<p>Hi {},</p><p>Your order <strong>{}</strong> has been cancelled.</p>\
             <p>If you have any questions, please contact our support team.</p>",
            updated.first_name, updated.order_number
        );
        if let Err(e) = sender.send(&updated.email, &subject, &html).await {
            tracing::warn!(error = %e, order_id = %id, "Failed to send cancellation email");
        }
    }

    Ok(Json(ApiResponse::ok(CancelOrderResponse {
        order: updated,
        needs_refund,
    })))
}

/// POST /api/v1/admin/orders/{id}/confirm-payment
///
/// Confirms a wire-transfer order once the funds have been verified in the
/// bank account. Runs the unified `confirm_payment` pipeline (payment-
/// received email, invoice, Telegram) with the FX-drift check in log-only
/// mode — the admin has already eyeballed the received amount, so a hard
/// reject would be wrong.
pub async fn confirm_wire_payment(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.order_repo();

    let order = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if order.payment_method != "wire_transfer" {
        return Err(CoreError::Conflict(
            "Order was not paid by wire transfer".into(),
        ));
    }
    if order.status != "pending_payment" {
        return Err(CoreError::Conflict(format!(
            "Order status is {}, expected pending_payment",
            order.status
        )));
    }

    let confirmed =
        crate::services::payment_pipeline::confirm_payment_allow_drift(&state, id, "WireTransfer")
            .await?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "confirmed": confirmed,
        "order_id": id,
    }))))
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

/// `POST /api/v1/admin/orders/{id}/release-stock`
///
/// Admin escape hatch — manually release stock reservation for a stuck order.
/// Useful when the reservation timeout worker fails or an order is stuck in
/// `pending_payment` beyond the timeout.
pub async fn release_stock(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    state
        .stock_service()
        .release_reservation(id)
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Stock release failed: {e}")))?;

    // Also cancel the order so abandoned-cart worker doesn't email about it.
    if let Err(e) = state.order_repo().cancel(id).await {
        tracing::error!(error = %e, order_id = %id, "Admin cancel order failed");
    }

    tracing::info!(order_id = %id, "Stock reservation released and order cancelled via admin escape hatch");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "released": true,
        "order_id": id,
    }))))
}
