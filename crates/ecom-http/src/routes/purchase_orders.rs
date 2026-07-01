//! B2B Purchase Order routes.
//!
//! - `POST /api/v1/orders/po` — submit a purchase order (auth required).
//! - `GET  /api/v1/admin/purchase-orders` — list POs (admin/manager).
//! - `GET  /api/v1/admin/purchase-orders/{id}` — PO detail (admin/manager).
//! - `PATCH /api/v1/admin/purchase-orders/{id}/status` — approve/reject (admin/manager).
//! - `GET  /api/v1/admin/purchase-orders/{id}/invoice` — HTML invoice (admin/manager).
//!
//! The invoice endpoint reuses the same branded HTML pattern as
//! [`crate::routes::admin_orders::order_invoice`].

use std::fmt::Write;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::Response;
use axum::http::header;
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::po_repo::{CreatePurchaseOrder, PurchaseOrderRow};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::{AuthUser, RequireAdminOrManager};
use crate::state::AppState;

/// Query params for the admin PO list endpoint.
#[derive(Debug, Deserialize)]
pub struct ListPoParams {
    pub status: Option<String>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

/// Request body for `POST /api/v1/orders/po`.
#[derive(Debug, Deserialize)]
pub struct SubmitPoRequest {
    pub po_number: String,
    pub company_name: String,
    pub company_email: String,
    pub company_address: Option<String>,
    pub vat_number: Option<String>,
    pub order_id: Option<Uuid>,
    #[serde(default = "default_net_terms")]
    pub net_terms_days: i32,
    pub total_amount: rust_decimal::Decimal,
    #[serde(default = "default_currency")]
    pub currency: String,
    pub notes: Option<String>,
}

const fn default_net_terms() -> i32 {
    30
}

fn default_currency() -> String {
    "GBP".to_string()
}

/// Request body for `PATCH /api/v1/admin/purchase-orders/{id}/status`.
#[derive(Debug, Deserialize)]
pub struct UpdatePoStatusRequest {
    pub status: String,
}

/// Allowed lifecycle states for a purchase order.
const VALID_PO_STATUSES: &[&str] = &["pending", "approved", "rejected", "invoiced", "paid"];

/// Response wrapping the created PO with its row.
#[derive(Debug, Serialize)]
pub struct SubmitPoResponse {
    pub purchase_order: PurchaseOrderRow,
}

/// POST /api/v1/orders/po — submit a purchase order.
///
/// Authenticated customers can submit a B2B purchase order. The authenticated
/// user ID is bound to the PO unless an explicit `user_id` was supplied.
pub async fn submit_purchase_order(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<SubmitPoRequest>,
) -> Result<Json<ApiResponse<SubmitPoResponse>>, CoreError> {
    if !state.config().b2b_enabled {
        return Err(CoreError::BadRequest(
            "B2B purchase orders are not enabled".into(),
        ));
    }

    if body.po_number.trim().is_empty() {
        return Err(CoreError::BadRequest("po_number is required".into()));
    }
    if body.company_name.trim().is_empty() {
        return Err(CoreError::BadRequest("company_name is required".into()));
    }
    if body.company_email.trim().is_empty() {
        return Err(CoreError::BadRequest("company_email is required".into()));
    }
    if body.net_terms_days < 0 {
        return Err(CoreError::BadRequest(
            "net_terms_days cannot be negative".into(),
        ));
    }

    let user_id = auth
        .user_id
        .parse::<Uuid>()
        .map_err(|_| CoreError::BadRequest("Invalid user ID".into()))?;

    let repo = state.purchase_order_repo();

    // Reject duplicate PO numbers up front.
    if repo.find_by_po_number(&body.po_number).await?.is_some() {
        return Err(CoreError::Conflict("po_number already exists".into()));
    }

    let input = CreatePurchaseOrder {
        po_number: body.po_number,
        user_id: Some(user_id),
        company_name: body.company_name,
        company_email: body.company_email,
        company_address: body.company_address,
        vat_number: body.vat_number,
        order_id: body.order_id,
        net_terms_days: body.net_terms_days,
        total_amount: body.total_amount,
        currency: body.currency,
        notes: body.notes,
    };

    let purchase_order = repo.create(input).await?;

    tracing::info!(
        po_id = %purchase_order.id,
        po_number = %purchase_order.po_number,
        user_id = %user_id,
        "Purchase order submitted"
    );

    Ok(Json(ApiResponse::ok(SubmitPoResponse { purchase_order })))
}

/// GET /api/v1/admin/purchase-orders — list purchase orders.
pub async fn list_purchase_orders(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ListPoParams>,
) -> Result<Json<PaginatedResponse<PurchaseOrderRow>>, CoreError> {
    let repo = state.purchase_order_repo();
    let status = params.status.as_deref().unwrap_or("pending");
    let page = i64::from(params.page.unwrap_or(1).max(1));
    let limit = i64::from(params.per_page.unwrap_or(20).clamp(1, 100));
    let (rows, total) = repo.list_by_status(status, page, limit).await?;

    let pagination = PaginationParams {
        page: Some(u32::try_from(page).unwrap_or(1)),
        per_page: Some(u32::try_from(limit).unwrap_or(20)),
    };
    let total = u64::try_from(total).unwrap_or(0);
    Ok(Json(PaginatedResponse::new(rows, total, &pagination)))
}

/// GET /api/v1/admin/purchase-orders/{id} — PO detail.
pub async fn get_purchase_order(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<PurchaseOrderRow>>, CoreError> {
    let po = state
        .purchase_order_repo()
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Purchase order not found".into()))?;
    Ok(Json(ApiResponse::ok(po)))
}

/// PATCH /api/v1/admin/purchase-orders/{id}/status — approve/reject/etc.
pub async fn update_purchase_order_status(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdatePoStatusRequest>,
) -> Result<Json<ApiResponse<PurchaseOrderRow>>, CoreError> {
    let status = body.status.trim().to_lowercase();
    if !VALID_PO_STATUSES.contains(&status.as_str()) {
        return Err(CoreError::BadRequest(format!(
            "Invalid status: {status}. Must be one of: {}",
            VALID_PO_STATUSES.join(", ")
        )));
    }

    let po = state
        .purchase_order_repo()
        .update_status(id, &status)
        .await?;

    tracing::info!(po_id = %id, status = %status, "Purchase order status updated");

    Ok(Json(ApiResponse::ok(po)))
}

/// GET /api/v1/admin/purchase-orders/{id}/invoice — branded HTML invoice.
///
/// Returns the same style of branded HTML as
/// [`crate::routes::admin_orders::order_invoice`].
#[allow(clippy::too_many_lines)]
pub async fn purchase_order_invoice(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Response<String>, CoreError> {
    let po = state
        .purchase_order_repo()
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Purchase order not found".into()))?;

    // Calculate the due date from net terms.
    let created_date = po.created_at.format("%Y-%m-%d").to_string();
    let due_date = (po.created_at + chrono::Duration::days(i64::from(po.net_terms_days)))
        .format("%Y-%m-%d")
        .to_string();

    let company_address = po.company_address.clone().unwrap_or_default();
    let vat_line = po
        .vat_number
        .as_ref()
        .filter(|s| !s.trim().is_empty())
        .map(|v| format!("<strong>VAT:</strong> {v}<br>"))
        .unwrap_or_default();
    let order_line = po
        .order_id
        .map(|o| format!("<strong>Linked order:</strong> {o}<br>"))
        .unwrap_or_default();
    let notes_line = po
        .notes
        .as_ref()
        .filter(|s| !s.trim().is_empty())
        .map(|n| format!("<tr><td colspan=\"2\"><strong>Notes:</strong> {n}</td></tr>"))
        .unwrap_or_default();

    let currency_sym = match po.currency.to_uppercase().as_str() {
        "GBP" => "£",
        "EUR" => "€",
        "USD" => "$",
        _ => "",
    };

    let mut total_row = String::new();
    let _ = writeln!(
        total_row,
        "<tr class=\"totals\"><td>Total ({net} {terms} days)</td><td class=\"num\">{sym}{amount:.2}</td></tr>",
        net = po.currency,
        terms = po.net_terms_days,
        sym = currency_sym,
        amount = po.total_amount,
    );

    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"><title>Purchase Order {inv}</title>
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
  <h1>Purchase Order {inv}</h1>
  <div class="meta">
    <div>
      <strong>Issued:</strong> {created}<br>
      <strong>Due:</strong> {due}<br>
      <strong>Status:</strong> <span class="status">{status}</span>
    </div>
    <div>
      <strong>Billed to:</strong><br>
      {company}<br>
      {email}<br>
      {addr}
      {vat}
      {order}
    </div>
  </div>
  <table>
    <thead><tr><th>Line</th><th class="num">Amount</th></tr></thead>
    <tbody>
      {notes_line}
      {total_row}
    </tbody>
  </table>
</body></html>"#,
        inv = po.po_number,
        created = created_date,
        due = due_date,
        status = po.status,
        company = po.company_name,
        email = po.company_email,
        addr = company_address,
        vat = vat_line,
        order = order_line,
        notes_line = notes_line,
        total_row = total_row,
    );

    Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(html)
        .map_err(|e| CoreError::Internal(e.into()))
}
