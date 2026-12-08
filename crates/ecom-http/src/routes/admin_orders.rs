use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::Response;
use axum::http::header;
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::order_repo::{OrderFilters, OrderItemRow, OrderRepo, OrderRow};
use ecom_worker::assemble_invoice_data;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;
use crate::state::brand_info_from_config;

/// Vendor-staff ownership gate: `Some(vendor)` tokens may only touch orders
/// belonging to their vendor. Full admins (`None`) see everything.
fn assert_vendor_order(vendor: Option<uuid::Uuid>, order: &OrderRow) -> Result<(), CoreError> {
    match vendor {
        Some(v) if order.vendor_id == Some(v) => Ok(()),
        Some(_) => Err(CoreError::NotFound("Order not found".into())),
        None => Ok(()),
    }
}
pub async fn list_orders(
    auth: crate::middleware::auth::VendorScope,
    State(state): State<AppState>,
    mut filters: Query<OrderFilters>,
) -> Result<Json<PaginatedResponse<OrderRow>>, CoreError> {
    let repo = state.order_repo();
    // Vendor staff are locked to their vendor server-side; a client-supplied
    // vendor_id is overwritten, never trusted.
    if auth.0.is_some() {
        filters.vendor_id = auth.0;
        filters.exclude_test = Some(true);
    }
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
    auth: crate::middleware::auth::VendorScope,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<OrderWithItems>>, CoreError> {
    let repo = state.order_repo();
    let order = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    assert_vendor_order(auth.0, &order)?;
    let items = repo.get_items(id).await?;
    let payments = state.payment_repo().list_by_order(id).await?;
    let shipment = state.shipping_repo().find_latest_by_order(id).await?;
    Ok(Json(ApiResponse::ok(OrderWithItems {
        order,
        items,
        payments,
        shipment,
    })))
}

pub async fn update_order_status(
    auth: crate::middleware::auth::VendorScope,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateStatusRequest>,
) -> Result<Json<ApiResponse<OrderRow>>, CoreError> {
    let repo = state.order_repo();

    // Validate state transition through the CANONICAL state machine
    // (`OrderStatus::transition_to`). This route previously carried an
    // inline transition table that (a) diverged from the enum's rules
    // and (b) wildcard-allowed every transition out of any status it
    // didn't know — including `under_review` and, later, collection
    // statuses. One machine, one truth.
    let current = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    assert_vendor_order(auth.0, &current)?;

    let from: ecom_core::OrderStatus = current
        .status
        .parse()
        .map_err(|e: String| CoreError::BadRequest(e))?;
    let to: ecom_core::OrderStatus = body.status.parse().map_err(CoreError::BadRequest)?;

    from.transition_to(to)
        .map_err(|e| CoreError::BadRequest(e.to_string()))?;

    // If cancelling, restore stock.
    if body.status == "cancelled"
        && current.status != "cancelled"
        && let Err(e) = state.stock_service().restore_stock(id).await
    {
        tracing::warn!(error = %e, order_id = %id, "Failed to restore stock on status change to cancelled");
    }

    // Status change is a pure state transition — it never sends email.
    // Shipping/delivered notifications are explicit admin actions via the
    // dedicated `send_shipping_email` / `send_delivered_email` endpoints below.
    let order = repo.update_status(id, &body.status).await?;

    // Best-effort status push (Web Push next to email): paid, ready and
    // collected transitions notify the customer; newly-runnable locker
    // orders notify subscribed couriers.
    if matches!(
        body.status.as_str(),
        "paid" | "ready_for_collection" | "collected"
    ) {
        let pool = state.pool().clone();
        let base = state.config().public_base_url.clone();
        let status = body.status.clone();
        tokio::spawn(crate::services::status_push::queue_status_push(
            pool, base, id, status,
        ));
    }

    // ── Dispatch handover (Wave M2) ─────────────────────────────────
    // When a dispatch order is marked ready, offer it to the rider
    // board (idempotent per order). Counter-paid dispatch orders never
    // pass the payment pipeline, so the kitchen-ready transition is
    // their handover moment.
    #[cfg(feature = "delivery")]
    if body.status == "ready_for_collection"
        && order.fulfilment_method == "dispatch"
        && let Err(e) = ops_dispatch::schema::offer_assignment(state.pool(), id).await
    {
        tracing::error!(error = %e, order_id = %id, "dispatch offer failed");
    }

    // ── Emit domain event for collection completion ────────────────
    // When an order transitions to "collected", publish an event so the
    // dispatch board and order status page show real-time updates.
    if body.status == "collected"
        && let Err(e) = sqlx::query(
            "INSERT INTO domain_events (id, topic, kind, payload)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(format!("order:{id}"))
        .bind("order.collected")
        .bind(serde_json::json!({
            "order_id": id.to_string(),
        }))
        .execute(state.pool())
        .await
    {
        tracing::warn!(
            error = %e,
            order_id = %id,
            "update_order_status: failed to emit order.collected event (non-fatal)"
        );
    }

    Ok(Json(ApiResponse::ok(order)))
}

/// `POST /api/v1/admin/orders/{id}/shipping-email`
///
/// Explicitly send the "order shipped" email to the customer. Carrier and
/// tracking number are both required — the request is rejected (and nothing
/// sent) if either is missing or invalid. Records `shipping_email_sent_at`
/// so the admin UI can warn before a re-send.
pub async fn send_shipping_email(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<ShippingEmailRequest>,
) -> Result<Json<ApiResponse<OrderRow>>, CoreError> {
    let repo = state.order_repo();
    let order = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    let shipping = resolve_shipping_info(&body.carrier, &body.tracking_number)?;

    // Persist fulfillment data before sending the notification. The admin
    // action is intentionally idempotent: a resend does not create another
    // shipment row, while the first send records the carrier and tracking
    // number durably.
    if order.shipping_email_sent_at.is_none() {
        state
            .shipping_repo()
            .create_shipment(
                id,
                &shipping.carrier_enum,
                &shipping.tracking_number,
                &shipping.tracking_url,
            )
            .await
            .map_err(|error| CoreError::Internal(error.into()))?;
        if order.status != "shipped" {
            let claimed = state
                .shipping_repo()
                .mark_order_shipped(id)
                .await
                .map_err(|error| CoreError::Internal(error.into()))?;
            if !claimed {
                // CAS lost: the order moved underneath us (cancelled/
                // refunded/already shipped by a concurrent action) —
                // refuse to send the shipping email for it.
                return Err(CoreError::Conflict(format!(
                    "order {id} is no longer in a shippable state"
                )));
            }
        }
    }

    let notifications = state
        .notifications()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Email service is not configured")))?;

    notifications
        .send_order_shipped(
            id,
            &order.email,
            &order.first_name,
            &order.order_number,
            &shipping.carrier_display,
            &shipping.tracking_number,
            Some(&shipping.tracking_url),
            &order.locale,
            &order.secure_token.to_string(),
        )
        .await
        .map_err(CoreError::Internal)?;

    repo.mark_shipping_email_sent(id).await?;

    let updated = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    Ok(Json(ApiResponse::ok(updated)))
}

/// `POST /api/v1/admin/orders/{id}/delivered-email`
///
/// Explicitly send the "order delivered" email to the customer. Records
/// `delivered_email_sent_at` so the admin UI can warn before a re-send.
pub async fn send_delivered_email(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<OrderRow>>, CoreError> {
    let repo = state.order_repo();
    let order = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    let notifications = state
        .notifications()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Email service is not configured")))?;

    notifications
        .send_order_delivered(
            id,
            &order.email,
            &order.first_name,
            &order.order_number,
            &order.secure_token.to_string(),
            &order.locale,
        )
        .await
        .map_err(CoreError::Internal)?;

    repo.mark_delivered_email_sent(id).await?;

    let updated = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    Ok(Json(ApiResponse::ok(updated)))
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
    // Hard cap guard: the repo fetches at most 5001 rows (limit + 1 sentinel)
    // with a default 30-day window, so an unfiltered export can never drag the
    // whole orders table into memory (a prior OOM vector). Surface a clear
    // error instead of silently returning a partial CSV.
    const EXPORT_LIMIT: usize = 5000;
    let repo = state.order_repo();
    let orders = repo
        .export(
            params.status.as_deref(),
            params.from_date.as_deref(),
            params.to_date.as_deref(),
        )
        .await?;

    if orders.len() > EXPORT_LIMIT {
        return Err(CoreError::BadRequest(
            "Export limited to 5000 orders — add a date range or status filter to narrow the result"
                .into(),
        ));
    }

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
    let repo = state.order_repo();
    let order = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    let items = repo.get_items(id).await?;

    // Prefer a previously-allocated invoice number; fall back to a deterministic
    // transient label so the generated PDF always carries a stable identifier.
    let invoice_number = OrderRepo::new(state.pool().clone())
        .invoice_number_for(id)
        .await?
        .unwrap_or_else(|| format!("INV-DRAFT-{}", order.order_number));

    // Reuse the shared brand context (built once from brand.toml + logo) when
    // available; fall back to a logo-less build if the invoice pipeline wasn't
    // wired (e.g. email client not configured at startup).
    let brand = state
        .invoice_brand()
        .cloned()
        .unwrap_or_else(|| brand_info_from_config(state.brand_config(), state.config(), None));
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

    // The cancel gate is the machine's `can_cancel` predicate — previously
    // a drifted inline duplicate that refused processing/under_review/
    // ready_for_collection cancels the lifecycle allows (fraud rejection
    // and pre-collection cancels are table edges). Adopting the machine is
    // a deliberate policy expansion, pinned by Omni.OrderStatus.
    let cancellable = ecom_core::order_status::OrderStatus::parse(&order.status)
        .is_some_and(ecom_core::order_status::OrderStatus::can_cancel);
    if !cancellable {
        return Err(CoreError::BadRequest(format!(
            "Order cannot be cancelled: status is {}",
            order.status
        )));
    }

    let needs_refund = order.status == "paid";

    let updated = repo.cancel(id).await?;
    // Return any applied refund quota to the customer.
    let _ = state.store_credit().restore_order_credit(id).await;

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
/// Confirms an order once funds are verified, running the unified
/// `confirm_payment` pipeline (payment-received email, invoice, Telegram)
/// with the FX-drift check in log-only mode — the admin has already
/// eyeballed the received amount, so a hard reject would be wrong.
///
/// Covers wire transfer by nature plus every manual-verify rail whose
/// webhook/redirect confirmation may have been lost (Fena, Wallid) and
/// crypto orders paid outside their address window (the poller normally
/// covers on-time payments; this is the admin escape hatch).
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

    // Manual confirmation runs the FULL pipeline (email, invoice, loyalty,
    // referral — unlike the bare PATCH status flip) for every manual-verify
    // rail: wire transfer by nature, plus the bank rails whose redirect or
    // webhook confirmation may have been lost (the reconciler normally
    // covers these; this is the admin escape hatch).
    let provider_label = match order.payment_method.as_str() {
        "wire_transfer" => "WireTransfer",
        "fena" => "Fena",
        "wallid" => "Wallid",
        // Crypto manual confirmation: the admin escape hatch for payments
        // the poller missed or that arrived after expiry (funds verified
        // out-of-band on the explorer). Runs the full pipeline.
        "crypto" => "Crypto",
        // Revolut: same manual-verify pattern as wire transfer — the admin
        // eyeballs the Revolut dashboard and clicks Confirm.
        "revolut" => "Revolut",
        other => {
            return Err(CoreError::Conflict(format!(
                "Manual payment confirmation is not available for payment method {other}"
            )));
        }
    };
    if order.status != "pending_payment" && order.status != "under_review" {
        return Err(CoreError::Conflict(format!(
            "Order status is {}, expected pending_payment or under_review",
            order.status
        )));
    }

    let confirmed =
        crate::services::payment_pipeline::confirm_payment_allow_drift(&state, id, provider_label)
            .await?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "confirmed": confirmed,
        "order_id": id,
    }))))
}

/// Re-sends the crypto-format Telegram ping for an already-paid order.
///
/// Operator retry for missed pings — deliberately side-effect-free apart
/// from the Telegram message itself: no emails, no invoice, no status
/// change. Repeatable; dedupe is by operator discipline, not state.
pub async fn send_telegram_ping(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let order = state
        .order_repo()
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if order.payment_method != "crypto" {
        return Err(CoreError::Conflict(
            "Telegram ping is only available for crypto orders".into(),
        ));
    }
    if order.status != "paid" {
        return Err(CoreError::Conflict(format!(
            "Order status is {}, expected paid",
            order.status
        )));
    }

    let (_pay_id, coin, amount, confirmations) = state
        .payment_repo()
        .find_latest_by_order(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("No payment record for this order".into()))?;

    let brand = state.brand_config();
    if brand.server.telegram_bot_token.is_empty() || brand.server.telegram_chat_id.is_empty() {
        return Err(CoreError::Conflict(
            "Telegram notifications are not configured".into(),
        ));
    }

    crate::services::telegram::notify_crypto_paid(
        &brand.server.telegram_bot_token,
        &brand.server.telegram_chat_id,
        &order.order_number,
        &order.email,
        &coin,
        &amount.to_string(),
        confirmations,
        &order.total.to_string(),
    )
    .await
    .map_err(|e| {
        tracing::warn!(error = %e, order_id = %id, "send_telegram_ping: Telegram API rejected ping");
        CoreError::Internal(anyhow::anyhow!("Telegram API error: {e}"))
    })?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "sent": true,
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
    pub payments: Vec<ecom_db::repositories::payment_repo::PaymentDetailRow>,
    pub shipment: Option<ecom_db::repositories::shipping_repo::ShipmentRow>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateStatusRequest {
    pub status: String,
}

/// Body for the explicit "send shipping email" action.
#[derive(Debug, Deserialize)]
pub struct ShippingEmailRequest {
    pub carrier: String,
    pub tracking_number: String,
}

/// Resolved carrier + tracking details for a shipped notification.
pub struct ResolvedShipping {
    /// Enum value used when persisting to the `shipments.carrier` column
    /// (e.g. `royal_mail`) — must match the Postgres `carrier` enum.
    pub carrier_enum: String,
    /// Human-readable carrier name shown to the customer in the email
    /// (e.g. `Royal Mail`).
    pub carrier_display: String,
    /// Normalized tracking number.
    pub tracking_number: String,
    /// Carrier tracking URL for the supplied tracking number.
    pub tracking_url: String,
}

/// Resolve carrier + tracking number into the enum value, display name, and
/// tracking URL for a shipped notification. Both are required — an empty or
/// invalid value is rejected before any email is sent.
fn resolve_shipping_info(
    carrier: &str,
    tracking_number: &str,
) -> Result<ResolvedShipping, CoreError> {
    let carrier = carrier.trim();
    let tracking = tracking_number.trim();
    if carrier.is_empty() || tracking.is_empty() {
        return Err(CoreError::BadRequest(
            "Carrier and tracking number are both required".to_string(),
        ));
    }
    let carrier_lower = carrier.to_lowercase();
    // Royal Mail only. The `Carrier` enum keeps legacy variants (e.g. `Evri`)
    // so existing rows remain readable, but new shipments must use Royal Mail.
    if carrier_lower != "royal_mail" {
        return Err(CoreError::BadRequest(format!(
            "Invalid carrier '{carrier}'. Must be 'Royal Mail'"
        )));
    }
    let tracking_url =
        format!("https://www.royalmail.com/track-your-item#/tracking-results/{tracking}");
    Ok(ResolvedShipping {
        carrier_enum: "royal_mail".to_string(),
        carrier_display: "Royal Mail".to_string(),
        tracking_number: tracking.to_string(),
        tracking_url,
    })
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
    let _ = state.store_credit().restore_order_credit(id).await;
    if let Err(e) = state.order_repo().cancel(id).await {
        tracing::error!(error = %e, order_id = %id, "Admin cancel order failed");
    }

    tracing::info!(order_id = %id, "Stock reservation released and order cancelled via admin escape hatch");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "released": true,
        "order_id": id,
    }))))
}

// ── Terminal bulk actions ───────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct BulkStatusRequest {
    pub order_ids: Vec<Uuid>,
    pub status: String,
}

#[derive(Debug, serde::Serialize)]
pub struct BulkResult {
    pub order_id: Uuid,
    pub ok: bool,
    pub error: Option<String>,
}

/// `POST /api/v1/admin/orders/bulk-status`
///
/// Apply one status transition to many orders; per-row results so the
/// blotter can show partial success.
pub async fn bulk_update_status(
    auth: crate::middleware::auth::VendorScope,
    State(state): State<AppState>,
    Json(body): Json<BulkStatusRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if body.order_ids.is_empty() || body.order_ids.len() > 100 {
        return Err(CoreError::BadRequest("order_ids: 1-100 required".into()));
    }
    // Bounded-concurrency fan-out of the single-order transition (which owns
    // validation + side effects per order): same semantics as a serial loop,
    // but the wall time is ~len/8 instead of len round-trip latencies.
    let base_status = body.status.clone();
    let results: Vec<BulkResult> = futures::stream::iter(body.order_ids.iter().copied())
        .map(|id| {
            let auth = auth.clone();
            let state = state.clone();
            let status = base_status.clone();
            async move {
                let single = update_order_status(
                    auth,
                    State(state),
                    Path(id),
                    Json(UpdateStatusRequest { status }),
                )
                .await;
                match single {
                    Ok(_) => BulkResult {
                        order_id: id,
                        ok: true,
                        error: None,
                    },
                    Err(e) => BulkResult {
                        order_id: id,
                        ok: false,
                        error: Some(e.to_string().chars().take(180).collect()),
                    },
                }
            }
        })
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;
    let ok_count = results.iter().filter(|r| r.ok).count();
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "updated": ok_count,
        "failed": results.len() - ok_count,
        "results": results,
    }))))
}

// ── Pending stock reservations (TTL observability) ──────────────────

/// One `pending_payment` order currently holding a stock reservation.
/// `remaining_secs` goes negative when the order is past its rail's
/// timeout: the 5-minute reservation sweep will release it. Orders whose
/// payment method has no timeout (`remaining_secs: null`) are NEVER
/// auto-released — they need an explicit cancel.
#[derive(Debug, Serialize)]
pub struct PendingReservation {
    pub order_id: Uuid,
    pub order_number: String,
    pub payment_method: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub age_secs: i64,
    /// The rail's timeout in seconds; `None` = no auto-release.
    pub timeout_secs: Option<i64>,
    /// `timeout_secs - age_secs`; negative = awaiting the sweep.
    pub remaining_secs: Option<i64>,
    /// Order lines holding a batch reservation.
    pub reserved_lines: i64,
}

/// Mirror of the reservation timeout worker's rail map (the SQL in
/// `ecom_worker::reservation_timeout_worker::check_and_release`): any
/// method it does not match is never auto-released.
fn reservation_timeout_secs(
    cfg: &ecom_worker::reservation_timeout_worker::ReservationTimeoutConfig,
    payment_method: &str,
) -> Option<i64> {
    let mins = match payment_method {
        "stripe" | "gocardless_ibp" | "bacs_dd" | "paypal" => cfg.card_timeout_mins,
        "fena" | "wallid" => cfg.bank_rail_timeout_mins,
        "crypto" => cfg.crypto_timeout_mins,
        "gocardless" => cfg.dd_timeout_mins,
        _ => return None,
    };
    Some(mins * 60)
}

/// GET /api/v1/admin/orders/pending-reservations
///
/// Read-only ops view of stock held by unpaid orders, oldest first:
/// the age, the rail's timeout, and what remains (negative = the sweep
/// is due). Answers "is stock stuck?" without probe orders.
pub async fn pending_reservations(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<PendingReservation>>>, CoreError> {
    let rows: Vec<(Uuid, String, String, chrono::DateTime<chrono::Utc>, i64, i64)> =
        sqlx::query_as(
            r"SELECT o.id, o.order_number, o.payment_method, o.created_at,
                      EXTRACT(EPOCH FROM (NOW() - o.created_at))::bigint,
                      (SELECT COUNT(*) FROM order_items oi
                        WHERE oi.order_id = o.id AND oi.batch_id IS NOT NULL)::bigint
                 FROM orders o
                WHERE o.status = 'pending_payment'
                  AND EXISTS (SELECT 1 FROM order_items oi
                               WHERE oi.order_id = o.id AND oi.batch_id IS NOT NULL)
                ORDER BY o.created_at ASC
                LIMIT 200",
        )
        .fetch_all(state.pool())
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    let cfg = ecom_worker::reservation_timeout_worker::ReservationTimeoutConfig::default();
    let items = rows
        .into_iter()
        .map(
            |(order_id, order_number, payment_method, created_at, age_secs, reserved_lines)| {
                let timeout_secs = reservation_timeout_secs(&cfg, &payment_method);
                PendingReservation {
                    order_id,
                    order_number,
                    payment_method,
                    created_at,
                    age_secs,
                    timeout_secs,
                    remaining_secs: timeout_secs.map(|t| t - age_secs),
                    reserved_lines,
                }
            },
        )
        .collect();
    Ok(Json(ApiResponse::ok(items)))
}

#[cfg(test)]
mod reservation_map_tests {
    use super::*;
    use ecom_worker::reservation_timeout_worker::ReservationTimeoutConfig;

    #[test]
    fn rail_map_matches_the_worker_sql() {
        let cfg = ReservationTimeoutConfig::default();
        // The four groups in check_and_release's SQL.
        for m in ["stripe", "gocardless_ibp", "bacs_dd", "paypal"] {
            assert_eq!(reservation_timeout_secs(&cfg, m), Some(cfg.card_timeout_mins * 60), "{m}");
        }
        for m in ["fena", "wallid"] {
            assert_eq!(reservation_timeout_secs(&cfg, m), Some(cfg.bank_rail_timeout_mins * 60), "{m}");
        }
        assert_eq!(reservation_timeout_secs(&cfg, "crypto"), Some(cfg.crypto_timeout_mins * 60));
        assert_eq!(reservation_timeout_secs(&cfg, "gocardless"), Some(cfg.dd_timeout_mins * 60));
        // Unmatched methods are never auto-released.
        assert_eq!(reservation_timeout_secs(&cfg, "niftipay"), None);
    }
}

// ── Promotion configuration preview (read-only ops view) ────────────

#[derive(Debug, Deserialize)]
pub struct PromotionPreviewQuery {
    /// Basket subtotal to resolve against (default 0 = the entry rung).
    pub subtotal: Option<rust_decimal::Decimal>,
}

/// What the live promotion config would do for a given basket right now:
/// the winning layer, the discount, and the next rung. Ops answers
/// "why did this order get 10%?" without reading brand.toml + redeploying.
#[derive(Debug, Serialize)]
pub struct PromotionPreview {
    pub subtotal: rust_decimal::Decimal,
    /// `Some("Standing")` / `Some("Holiday(black-friday)")` / ... when a layer wins.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discount: Option<rust_decimal::Decimal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub credit_back_percent: u32,
    pub free_shipping: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_tier: Option<PreviewTier>,
    pub standing_enabled: bool,
    /// The standing ladder's rungs, cheapest first.
    pub ladder_tiers: Vec<PreviewTier>,
    pub holidays_enabled: usize,
}

#[derive(Debug, Serialize)]
pub struct PreviewTier {
    pub min_subtotal: rust_decimal::Decimal,
    pub discount_percent: u32,
    pub free_shipping: bool,
    pub credit_back_percent: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

fn preview_tier(t: &ecom_core::brand_config::BlackFridayTier) -> PreviewTier {
    PreviewTier {
        min_subtotal: rust_decimal::Decimal::from(t.min_subtotal_pence) / rust_decimal::Decimal::from(100),
        discount_percent: t.discount_percent,
        free_shipping: t.free_shipping,
        credit_back_percent: t.credit_back_percent,
        label: t.label.clone(),
    }
}

/// GET /api/v1/admin/promotions?subtotal=200.00
pub async fn promotion_preview(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(q): Query<PromotionPreviewQuery>,
) -> Json<ApiResponse<PromotionPreview>> {
    use rust_decimal::Decimal;
    let subtotal = q.subtotal.unwrap_or(Decimal::ZERO);
    let now = chrono::Utc::now();
    let cfg = state.brand_config();
    let active = ecom_core::promotions::resolve_active_promotion(cfg, subtotal, now);
    let standing = cfg.promotions.as_ref().and_then(|p| p.standing.as_ref());
    let next = active
        .as_ref()
        .and_then(|r| r.next_tier.clone())
        .or_else(|| ecom_core::promotions::ladder_next_tier(cfg, subtotal, now))
        .map(|n| PreviewTier {
            min_subtotal: Decimal::from(n.min_subtotal_pence) / Decimal::from(100),
            discount_percent: n.discount_percent,
            free_shipping: false,
            credit_back_percent: 0,
            label: n.label,
        });
    Json(ApiResponse::ok(PromotionPreview {
        subtotal,
        source: active.as_ref().map(|r| format!("{:?}", r.source)),
        discount: active.as_ref().map(|r| r.discount),
        label: active.as_ref().and_then(|r| r.tier_label.clone()),
        credit_back_percent: active.as_ref().map_or(0, |r| r.credit_back_percent),
        free_shipping: active.as_ref().map_or(false, |r| r.free_shipping),
        next_tier: next,
        standing_enabled: standing.map_or(false, |s| s.enabled),
        ladder_tiers: standing
            .map(|s| s.tiers.iter().map(preview_tier).collect())
            .unwrap_or_default(),
        holidays_enabled: cfg
            .promotions
            .as_ref()
            .map_or(0, |p| p.holidays.iter().filter(|h| h.enabled).count()),
    }))
}
