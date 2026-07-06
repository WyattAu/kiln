use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use ecom_core::{ApiResponse, CoreError, PaginationParams};
use ecom_db::repositories::product_repo::VariantForOrder;
use ecom_email::templates::{OrderConfirmationData, OrderItemData};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::{AuthUser, validate_token};
use crate::state::AppState;

/// Free shipping threshold in GBP. Orders at or above this value ship free.
fn free_shipping_threshold() -> Decimal {
    Decimal::new(5000, 2)
}

/// Standard shipping cost in GBP.
fn standard_shipping_cost() -> Decimal {
    Decimal::new(499, 2)
}

/// POST /api/v1/orders/validate - validate cart items against DB
///
/// OPTIMIZATION: Replaced N+1 pattern (querying each variant individually in a loop)
/// with a single batch query using `WHERE pv.id = ANY($1)`.
pub async fn validate_cart(
    State(state): State<AppState>,
    Json(body): Json<ValidateCartRequest>,
) -> Result<Json<ApiResponse<CartValidation>>, CoreError> {
    if body.items.is_empty() {
        return Err(CoreError::BadRequest("Cart is empty".into()));
    }

    let variant_ids: Vec<Uuid> = body.items.iter().map(|i| i.variant_id).collect();

    let variants = state
        .product_repo()
        .fetch_variants_active_by_ids(&variant_ids)
        .await?;

    let variant_map: std::collections::HashMap<Uuid, VariantForOrder> =
        variants.into_iter().map(|v| (v.id, v)).collect();

    let mut validated_items = Vec::with_capacity(body.items.len());
    let mut subtotal = Decimal::ZERO;

    for item in &body.items {
        let variant = variant_map
            .get(&item.variant_id)
            .ok_or_else(|| CoreError::NotFound(format!("Variant {} not found", item.variant_id)))?;

        if variant.stock < item.quantity {
            return Err(CoreError::BadRequest(format!(
                "Insufficient stock for {}",
                variant.name
            )));
        }

        subtotal += variant.price * Decimal::from(item.quantity);
        validated_items.push(ValidatedItem {
            variant_id: item.variant_id,
            product_name: variant.product_name.clone(),
            variant_name: variant.name.clone(),
            price: variant.price,
            quantity: item.quantity,
            in_stock: true,
        });
    }

    let shipping = if subtotal >= free_shipping_threshold() {
        Decimal::ZERO
    } else {
        standard_shipping_cost()
    };
    let total = subtotal + shipping;

    Ok(Json(ApiResponse::ok(CartValidation {
        valid: true,
        items: validated_items,
        subtotal,
        shipping,
        total,
    })))
}

/// POST /api/v1/orders/validate-prices - validate prices match DB
///
/// OPTIMIZATION: Replaced N+1 pattern (querying each variant individually in a loop)
/// with a single batch query using `WHERE pv.id = ANY($1)`.
pub async fn validate_prices(
    State(state): State<AppState>,
    Json(body): Json<ValidatePricesRequest>,
) -> Result<Json<ApiResponse<PriceValidation>>, CoreError> {
    if body.items.is_empty() {
        return Ok(Json(ApiResponse::ok(PriceValidation {
            valid: true,
            errors: Vec::new(),
        })));
    }

    let variant_ids: Vec<Uuid> = body.items.iter().map(|i| i.variant_id).collect();

    let db_variants = state
        .product_repo()
        .fetch_variant_prices_by_ids(&variant_ids)
        .await?;

    let variant_map: std::collections::HashMap<Uuid, (Decimal, bool, bool)> = db_variants
        .into_iter()
        .map(|v| (v.id, (v.price, v.is_active, v.product_active)))
        .collect();

    let mut errors = Vec::with_capacity(body.items.len());
    let mut all_valid = true;

    for item in &body.items {
        if let Some((db_price, variant_active, product_active)) = variant_map.get(&item.variant_id)
        {
            if !variant_active || !product_active {
                all_valid = false;
                errors.push(PriceValidationError {
                    variant_id: item.variant_id,
                    message: "Variant or product is inactive".to_string(),
                });
            } else if *db_price != item.price {
                all_valid = false;
                errors.push(PriceValidationError {
                    variant_id: item.variant_id,
                    message: format!("Price mismatch: expected {}, got {}", db_price, item.price),
                });
            }
        } else {
            all_valid = false;
            errors.push(PriceValidationError {
                variant_id: item.variant_id,
                message: "Variant not found".to_string(),
            });
        }
    }

    Ok(Json(ApiResponse::ok(PriceValidation {
        valid: all_valid,
        errors,
    })))
}

/// POST /api/v1/orders - create order
///
/// OPTIMIZATION: Replaced N+1 pattern (querying each variant individually in a loop)
/// with a single batch query using `WHERE pv.id = ANY($1)`.
#[allow(clippy::too_many_lines)]
pub async fn create_order(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CreateOrderRequest>,
) -> Result<Json<ApiResponse<OrderCreated>>, CoreError> {
    match create_order_inner(&state, &headers, body).await {
        Ok(ok) => Ok(ok),
        Err(e) => {
            tracing::error!(error = %e, "create_order failed");
            Err(e)
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn create_order_inner(
    state: &AppState,
    headers: &HeaderMap,
    body: CreateOrderRequest,
) -> Result<Json<ApiResponse<OrderCreated>>, CoreError> {
    // ── Phase 1: Validate request ────────────────────────────────
    validate_order_request(&body)?;

    // ── Phase 2: Fetch & validate variants, compute subtotal ─────
    let (order_items_data, subtotal) = fetch_and_validate_variants(state, &body).await?;

    // ── Phase 3: Calculate shipping + total ──────────────────────
    let shipping = calculate_shipping(subtotal);
    let total = subtotal + shipping;

    // ── Phase 4: Generate order number + token ───────────────────
    let now = chrono::Utc::now();
    let order_number = format!(
        "KP-{}-{:04}",
        now.format("%Y%m%d"),
        rand::random::<u16>() % 10000
    );
    let token = Uuid::new_v4();

    // ── Phase 5: Extract user_id from JWT if present ─────────────
    let user_id = extract_user_id(headers, state);

    tracing::info!(
        order_number = %order_number,
        email = %body.email,
        subtotal = %subtotal,
        shipping = %shipping,
        total = %total,
        user_id = ?user_id,
        "create_order: inserting order"
    );

    // ── Phase 6: Persist order + items ───────────────────────────
    let items_for_repo: Vec<(Uuid, &str, &str, Decimal, i32)> = order_items_data
        .iter()
        .map(|(v, qty)| {
            (
                v.id,
                v.product_name.as_str(),
                v.name.as_str(),
                v.price,
                *qty,
            )
        })
        .collect();

    let (order_id, _, _) = state
        .order_repo()
        .create_order_with_items(
            &order_number,
            &body.email,
            &body.first_name,
            &body.last_name,
            body.phone.as_deref(),
            body.notes.as_deref(),
            subtotal,
            shipping,
            total,
            token,
            body.shipping_address.as_ref(),
            body.billing_address.as_ref(),
            user_id,
            &body.payment_method,
            &items_for_repo,
        )
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "create_order: FAILED to insert order with items");
            CoreError::Internal(e.into())
        })?;

    tracing::info!(order_id = %order_id, "create_order: order committed");

    // NOTE: Invoice is NOT sent on order creation. It's only sent AFTER
    // payment is confirmed (crypto poller or GoCardless webhook).

    // ── Phase 7: Send order confirmation email ───────────────────
    send_order_confirmation_email(
        state,
        &body,
        &order_items_data,
        order_id,
        &order_number,
        token,
        subtotal,
    )
    .await;

    Ok(Json(ApiResponse::ok(OrderCreated {
        order_id: order_id.to_string(),
        order_number,
        token: token.to_string(),
        subtotal,
        shipping,
        total,
        payment_method: body.payment_method.clone(),
    })))
}

/// Validate order request: non-empty items, prohibited countries.
fn validate_order_request(body: &CreateOrderRequest) -> Result<(), CoreError> {
    if body.items.is_empty() {
        return Err(CoreError::BadRequest(
            "Order must contain at least one item".into(),
        ));
    }

    if let Some(addr) = &body.shipping_address
        && let Some(country) = addr.get("country").and_then(|c| c.as_str())
    {
        let prohibited = matches!(country.to_uppercase().as_str(), "AU" | "NZ" | "JP");
        if prohibited {
            return Err(CoreError::BadRequest(
                "We are unable to ship to this country due to import restrictions. Please contact us for alternatives.".into(),
            ));
        }
    }

    Ok(())
}

/// Fetch variants from DB, validate stock, compute subtotal.
async fn fetch_and_validate_variants(
    state: &AppState,
    body: &CreateOrderRequest,
) -> Result<(Vec<(VariantForOrder, i32)>, Decimal), CoreError> {
    let variant_ids: Vec<Uuid> = body.items.iter().map(|i| i.variant_id).collect();

    let db_variants = state
        .product_repo()
        .fetch_variants_active_by_ids(&variant_ids)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "create_order: failed to query variants");
            CoreError::Internal(e.into())
        })?;

    let variant_map: std::collections::HashMap<Uuid, VariantForOrder> =
        db_variants.into_iter().map(|v| (v.id, v)).collect();

    let mut subtotal = Decimal::ZERO;
    let mut order_items_data = Vec::with_capacity(body.items.len());

    for item in &body.items {
        let variant = variant_map.get(&item.variant_id).ok_or_else(|| {
            let err = format!("Variant {} not found", item.variant_id);
            tracing::error!(variant_id = %item.variant_id, "create_order: {}", err);
            CoreError::NotFound(err)
        })?;

        if variant.stock < item.quantity {
            return Err(CoreError::BadRequest(format!(
                "Insufficient stock for {}",
                variant.name
            )));
        }
        subtotal += variant.price * Decimal::from(item.quantity);
        order_items_data.push((variant.clone(), item.quantity));
    }

    Ok((order_items_data, subtotal))
}

/// Calculate shipping cost based on subtotal threshold.
fn calculate_shipping(subtotal: Decimal) -> Decimal {
    if subtotal >= free_shipping_threshold() {
        Decimal::ZERO
    } else {
        standard_shipping_cost()
    }
}

/// Extract `user_id` from JWT cookie if present.
fn extract_user_id(headers: &HeaderMap, state: &AppState) -> Option<Uuid> {
    headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|cookie_header| {
            cookie_header.split(';').find_map(|c| {
                let c = c.trim();
                c.strip_prefix("access_token=")
            })
        })
        .and_then(|token| validate_token(token, &state.config().jwt_secret).ok())
        .and_then(|claims| claims.sub.parse::<Uuid>().ok())
}

/// Send order confirmation email via notification service or email queue.
async fn send_order_confirmation_email(
    state: &AppState,
    body: &CreateOrderRequest,
    order_items_data: &[(VariantForOrder, i32)],
    order_id: Uuid,
    order_number: &str,
    token: Uuid,
    subtotal: Decimal,
) {
    let items_email: Vec<OrderItemData> = order_items_data
        .iter()
        .map(|(v, qty)| OrderItemData {
            product_name: v.product_name.clone(),
            variant_name: v.name.clone(),
            price: format!("{}", v.price),
            quantity: *qty,
            line_total: format!("{}", v.price * Decimal::from(*qty)),
        })
        .collect();

    if let Some(notifications) = state.notifications() {
        let token_str = token.to_string();
        if let Err(e) = notifications
            .send_order_confirmation(
                order_id,
                &body.email,
                &body.first_name,
                order_number,
                &format!("{subtotal}"),
                items_email.len(),
                items_email,
                &token_str,
            )
            .await
        {
            tracing::warn!(error = %e, "Failed to enqueue order confirmation email");
        }
    } else if let Some(sender) = state.email_sender() {
        let token_str = token.to_string();
        let base_url = state.config().public_base_url.clone();

        let data = OrderConfirmationData {
            first_name: body.first_name.clone(),
            order_number: order_number.to_string(),
            total: format!("{subtotal}"),
            item_count: items_email.len(),
            items: items_email,
            order_token: token_str,
            base_url,
        };
        let mut ctx = std::collections::HashMap::new();
        ctx.insert("first_name".to_string(), serde_json::json!(data.first_name));
        ctx.insert(
            "order_number".to_string(),
            serde_json::json!(data.order_number),
        );
        ctx.insert("total".to_string(), serde_json::json!(data.total));
        ctx.insert("item_count".to_string(), serde_json::json!(data.item_count));
        ctx.insert("items".to_string(), serde_json::json!(data.items));
        ctx.insert(
            "order_token".to_string(),
            serde_json::json!(data.order_token),
        );
        ctx.insert("base_url".to_string(), serde_json::json!(data.base_url));

        match ecom_email::templates::render("order_confirmation", &ctx) {
            Ok(html) => {
                if let Err(e) = sender
                    .send(
                        &body.email,
                        &format!("Order Confirmation - {order_number}"),
                        &html,
                    )
                    .await
                {
                    tracing::warn!(error = %e, "Failed to enqueue order confirmation email");
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "Failed to render order confirmation template");
            }
        }
    }
}

/// POST /api/v1/orders/lookup - find order by email + order number
pub async fn lookup_order(
    State(state): State<AppState>,
    Json(body): Json<LookupRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let order = state
        .order_repo()
        .find_by_email_and_order_number(&body.email, &body.order_number)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": order.id.to_string(),
        "order_number": order.order_number,
        "status": order.status,
        "total": order.total,
        "created_at": order.created_at.to_string(),
    }))))
}

/// GET /api/v1/orders/{token} - order detail by secure token
pub async fn get_order_by_token(
    State(state): State<AppState>,
    Path(token): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.order_repo();
    let order = repo
        .find_by_token(token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    let items = repo.get_items(order.id).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "order": order,
        "items": items,
    }))))
}

#[derive(Debug, Deserialize)]
pub struct ValidateCartRequest {
    pub items: Vec<CartItem>,
}

#[derive(Debug, Deserialize)]
pub struct CartItem {
    pub variant_id: Uuid,
    pub quantity: i32,
}

#[derive(Debug, Deserialize)]
pub struct ValidatePricesRequest {
    pub items: Vec<PriceCheckItem>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct PriceCheckItem {
    pub variant_id: Uuid,
    pub quantity: i32,
    pub price: Decimal,
}

#[derive(Debug, Serialize)]
pub struct PriceValidation {
    pub valid: bool,
    pub errors: Vec<PriceValidationError>,
}

#[derive(Debug, Serialize)]
pub struct PriceValidationError {
    pub variant_id: Uuid,
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateOrderRequest {
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub phone: Option<String>,
    pub notes: Option<String>,
    pub items: Vec<CartItem>,
    pub shipping_address: Option<serde_json::Value>,
    pub billing_address: Option<serde_json::Value>,
    /// Payment method selected at checkout: `crypto`, `gocardless`, or `gocardless_ibp`.
    /// Defaults to `crypto` if omitted for backward compatibility.
    #[serde(default = "default_payment_method")]
    pub payment_method: String,
}

/// Default payment method for backward compatibility with older clients.
fn default_payment_method() -> String {
    "crypto".to_string()
}

#[derive(Debug, Deserialize)]
pub struct LookupRequest {
    pub email: String,
    pub order_number: String,
}

#[derive(Debug, Serialize)]
pub struct CartValidation {
    pub valid: bool,
    pub items: Vec<ValidatedItem>,
    pub subtotal: Decimal,
    pub shipping: Decimal,
    pub total: Decimal,
}

#[derive(Debug, Serialize)]
pub struct ValidatedItem {
    pub variant_id: Uuid,
    pub product_name: String,
    pub variant_name: String,
    pub price: Decimal,
    pub quantity: i32,
    pub in_stock: bool,
}

#[derive(Debug, Serialize)]
pub struct OrderCreated {
    pub order_id: String,
    pub order_number: String,
    pub token: String,
    pub subtotal: Decimal,
    pub shipping: Decimal,
    pub total: Decimal,
    pub payment_method: String,
}

#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub struct OrderBasic {
    id: Uuid,
    order_number: String,
    status: String,
    total: Decimal,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct PaginatedOrders {
    pub orders: Vec<OrderBasic>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

/// GET /api/v1/orders/history - list orders for the current user
pub async fn order_history(
    State(state): State<AppState>,
    auth: AuthUser,
    axum::extract::Query(params): axum::extract::Query<PaginationParams>,
) -> Result<Json<ApiResponse<PaginatedOrders>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let repo = state.order_repo();
    let page = params.page();
    let per_page = params.per_page();

    let (orders, total) = repo.list_by_user_id(user_id, page, per_page).await?;

    let order_basics: Vec<OrderBasic> = orders
        .into_iter()
        .map(|o| OrderBasic {
            id: o.id,
            order_number: o.order_number,
            status: o.status,
            total: o.total,
            created_at: o.created_at,
        })
        .collect();

    Ok(Json(ApiResponse::ok(PaginatedOrders {
        orders: order_basics,
        total,
        page: i64::from(page),
        per_page: i64::from(per_page),
    })))
}

/// GET /`api/v1/orders/history/:order_number` - order detail for the current user
pub async fn order_history_detail(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(order_number): Path<String>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let repo = state.order_repo();

    let order = repo
        .find_by_user_id_and_order_number(user_id, &order_number)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    let items = repo.get_items(order.id).await?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "order": order,
        "items": items,
    }))))
}
