//! Group-order session routes (Wave F1).
//!
//! Shared baskets: host opens a session at one vendor → participants
//! join by 6-char code → each adds their own lines (extras/modifier
//! validation identical to checkout) → host places ONE combined order
//! (single-vendor rule stands; v1 is collection-only so totals carry
//! no shipping). Feature-gated behind `group_order`.

use axum::{
    Json,
    extract::{Path, State},
};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::create_order_input::CreateOrderInput;
use ecom_db::repositories::group_order_repo::{
    GroupItemRow, GroupOrderRepo, GroupParticipantRow, GroupSessionRow,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use uuid::Uuid;

use crate::state::AppState;

/// Session lifetime for new group orders.
const SESSION_TTL_MINUTES: i64 = 60;

/// All routes 404 unless the brand's `group_order` feature gate is on.
fn require_group_order(state: &AppState) -> Result<(), CoreError> {
    if state.brand_config().features.group_order {
        Ok(())
    } else {
        Err(CoreError::NotFound("Not found".into()))
    }
}

/// Load an actionable session by code: must exist and be joinable.
async fn open_session(repo: &GroupOrderRepo, code: &str) -> Result<GroupSessionRow, CoreError> {
    let _ = repo.expire_stale().await; // lazy sweep; failure is non-fatal
    repo.by_code(code)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .filter(|s| s.status == "open")
        .ok_or_else(|| CoreError::NotFound("Group order not found or closed".into()))
}

fn session_summary(
    session: &GroupSessionRow,
    participants: &[GroupParticipantRow],
    items: &[GroupItemRow],
) -> serde_json::Value {
    let total: Decimal = participants
        .iter()
        .map(|p| p.added_total)
        .fold(Decimal::ZERO, |a, b| a + b);
    serde_json::json!({
        "session": {
            "id": session.id,
            "code": session.code,
            "status": session.status,
            "vendor_id": session.vendor_id,
            "fulfilment_method": session.fulfilment_method,
            "expires_at": session.expires_at.to_rfc3339(),
            "placed_order_id": session.placed_order_id,
        },
        "participants": participants
            .iter()
            .map(|p| serde_json::json!({
                "id": p.id,
                "display_name": p.display_name,
                "added_total": p.added_total,
                "payment_status": p.payment_status,
            }))
            .collect::<Vec<_>>(),
        "items": items,
        "total": total,
    })
}

#[derive(Debug, Deserialize)]
pub struct CreateGroupSession {
    pub vendor_id: Uuid,
    pub host_email: String,
    #[serde(default)]
    pub host_name: String,
    /// v1: `collection` only (totals carry no shipping).
    #[serde(default = "default_fulfilment")]
    pub fulfilment_method: String,
    #[serde(default)]
    pub locker_site_id: Option<Uuid>,
}

fn default_fulfilment() -> String {
    "collection".into()
}

/// `POST /orders/group-sessions` — host opens a session.
pub async fn create_session(
    State(state): State<AppState>,
    Json(body): Json<CreateGroupSession>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_group_order(&state)?;
    if !body.host_email.contains('@') {
        return Err(CoreError::BadRequest("valid host email required".into()));
    }
    if body.fulfilment_method != "collection" {
        return Err(CoreError::BadRequest(
            "Group orders support collection only for now".into(),
        ));
    }
    let vendor = state
        .vendor_repo()
        .get(body.vendor_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .filter(|v| v.status == "active")
        .ok_or_else(|| CoreError::NotFound("Vendor not found".into()))?;
    let repo = GroupOrderRepo::new(state.pool().clone());
    let session = repo
        .create_session(
            vendor.id,
            body.host_email.trim().to_lowercase().as_str(),
            body.host_name.trim(),
            "collection",
            body.locker_site_id,
            chrono::Utc::now() + chrono::Duration::minutes(SESSION_TTL_MINUTES),
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "session_id": session.id,
        "code": session.code,
        "host_token": session.host_token,
        "expires_at": session.expires_at.to_rfc3339(),
        "vendor_name": vendor.name,
    }))))
}

/// `GET /orders/group-sessions/{code}` — live session state
/// (participants, items, running total; no tokens leaked).
pub async fn get_session(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_group_order(&state)?;
    let repo = GroupOrderRepo::new(state.pool().clone());
    let _ = repo.expire_stale().await;
    let session = repo
        .by_code(&code)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Group order not found".into()))?;
    let participants = repo
        .participants(session.id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let items = repo
        .items(session.id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(session_summary(
        &session,
        &participants,
        &items,
    ))))
}

#[derive(Debug, Deserialize)]
pub struct JoinGroup {
    pub display_name: String,
}

/// `POST /orders/group-sessions/{code}/join` — participant joins.
pub async fn join(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Json(body): Json<JoinGroup>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_group_order(&state)?;
    let name = body.display_name.trim();
    if name.is_empty() || name.len() > 40 {
        return Err(CoreError::BadRequest(
            "display_name must be 1–40 characters".into(),
        ));
    }
    let repo = GroupOrderRepo::new(state.pool().clone());
    let session = open_session(&repo, &code).await?;
    let participant = repo.join(session.id, name).await.map_err(|e| match &e {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            CoreError::Conflict("That name is taken in this group".into())
        }
        _ => CoreError::Internal(e.into()),
    })?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "participant_id": participant.id,
        "participant_token": participant.token,
        "display_name": participant.display_name,
    }))))
}

#[derive(Debug, Deserialize)]
pub struct AddGroupItem {
    pub participant_token: Uuid,
    pub variant_id: Uuid,
    pub quantity: i32,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub extras: Vec<Uuid>,
    #[serde(default)]
    pub modifier_groups: Vec<crate::routes::orders::CartModifierSelection>,
}

/// `POST /orders/group-sessions/{code}/items` — add a validated line.
/// Pricing/validation reuses the checkout path exactly (variant must
/// be active + in stock; extras/modifiers belong to the line's product;
/// required groups enforced).
#[allow(clippy::too_many_lines)]
pub async fn add_item(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Json(body): Json<AddGroupItem>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_group_order(&state)?;
    if body.quantity <= 0 || body.quantity > 20 {
        return Err(CoreError::BadRequest("quantity must be 1–20".into()));
    }
    let repo = GroupOrderRepo::new(state.pool().clone());
    let session = open_session(&repo, &code).await?;
    let participant = repo
        .participant_by_token(body.participant_token)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .filter(|p| p.session_id == session.id)
        .ok_or_else(|| CoreError::Unauthorized)?;

    // Same validation surface as create_order.
    let variant = state
        .product_repo()
        .fetch_variants_active_by_ids(std::slice::from_ref(&body.variant_id))
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .into_iter()
        .next()
        .ok_or_else(|| CoreError::NotFound("Dish not found".into()))?;
    if variant.stock < body.quantity {
        return Err(CoreError::BadRequest(format!(
            "Insufficient stock for {}",
            variant.product_name
        )));
    }
    let extras_catalog: std::collections::HashMap<Uuid, (Uuid, String, Decimal)> = state
        .product_repo()
        .fetch_extras_for_products(std::slice::from_ref(
            &variant.product_id.unwrap_or(Uuid::nil()),
        ))
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .into_iter()
        .map(|(id, pid, name, price)| (id, (pid, name, price)))
        .collect();
    let selected = crate::routes::orders::resolve_line_extras(
        &extras_catalog,
        &body.extras,
        variant.product_id,
        &variant.product_name,
    )?;
    let product_groups = match variant.product_id {
        Some(pid) => state
            .product_repo()
            .fetch_modifier_groups_for_products(std::slice::from_ref(&pid))
            .await
            .map_err(|e| CoreError::Internal(e.into()))?,
        None => Vec::new(),
    };
    let selected_groups = crate::routes::orders::validate_modifier_groups(
        &product_groups,
        &body.modifier_groups,
        &variant.product_name,
    )?;

    let extra_delta: Decimal = selected.iter().map(|e| e.price).sum();
    let modifier_delta: Decimal = selected_groups
        .iter()
        .flat_map(|g| g.options.iter())
        .map(|o| o.price_delta)
        .sum();
    let unit = variant.price + extra_delta + modifier_delta;

    // Snapshot shape v2 (identical to order_items.extras).
    let mut snapshot: Vec<serde_json::Value> = selected
        .iter()
        .map(|e| serde_json::json!({ "name": e.name, "price": e.price }))
        .collect();
    for group in &selected_groups {
        snapshot.push(serde_json::json!({
            "group": group.name,
            "options": group
                .options
                .iter()
                .map(|o| serde_json::json!({ "name": o.name, "price": o.price_delta }))
                .collect::<Vec<_>>(),
        }));
    }

    let item = repo
        .add_item(
            session.id,
            participant.id,
            variant.id,
            &variant.product_name,
            &variant.name,
            unit,
            body.quantity,
            body.notes
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            serde_json::to_value(snapshot).unwrap_or_else(|_| serde_json::json!([])),
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    let participants = repo
        .participants(session.id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let items = repo
        .items(session.id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "item": item,
        "participant_total": participant.added_total + unit * Decimal::from(body.quantity),
        "session": session_summary(&session, &participants, &items),
    }))))
}

#[derive(Debug, Deserialize)]
pub struct PayGroupShare {
    pub participant_token: Uuid,
    /// v1: `counter` (pay the host / at collection). Stripe splits are
    /// the documented v1.1 follow-up.
    pub payment_method: String,
}

/// `POST /orders/group-sessions/{code}/pay` — participant settles.
pub async fn pay_share(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Json(body): Json<PayGroupShare>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_group_order(&state)?;
    if body.payment_method != "counter" {
        return Err(CoreError::BadRequest(
            "Only counter payment is available for group orders right now".into(),
        ));
    }
    let repo = GroupOrderRepo::new(state.pool().clone());
    let session = open_session(&repo, &code).await?;
    let participant = repo
        .participant_by_token(body.participant_token)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .filter(|p| p.session_id == session.id)
        .ok_or_else(|| CoreError::Unauthorized)?;
    repo.mark_paid(participant.id, "counter", None)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "payment_status": "paid" }),
    )))
}

#[derive(Debug, Deserialize)]
pub struct PlaceGroupOrder {
    pub host_token: Uuid,
}

/// `POST /orders/group-sessions/{code}/place` — host places the
/// combined order. Creates one `collection` order (email = host,
/// payment = counter, lines = every participant's items), reserves
/// stock, and reconciles the money invariant:
/// `order.total == Σ participant.added_total`.
#[allow(clippy::too_many_lines)]
pub async fn place(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Json(body): Json<PlaceGroupOrder>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_group_order(&state)?;
    let repo = GroupOrderRepo::new(state.pool().clone());
    let session = open_session(&repo, &code).await?;
    if session.host_token != body.host_token {
        return Err(CoreError::Forbidden("Only the host can place".into()));
    }
    let participants = repo
        .participants(session.id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if participants.is_empty() {
        return Err(CoreError::BadRequest("Nobody has joined yet".into()));
    }
    let unpaid = participants
        .iter()
        .filter(|p| p.payment_status != "paid")
        .map(|p| p.display_name.clone())
        .collect::<Vec<_>>();
    if !unpaid.is_empty() {
        return Err(CoreError::BadRequest(format!(
            "Waiting on: {}",
            unpaid.join(", ")
        )));
    }
    let items = repo
        .items(session.id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if items.is_empty() {
        return Err(CoreError::BadRequest("The basket is empty".into()));
    }

    let expected: Decimal = participants
        .iter()
        .map(|p| p.added_total)
        .fold(Decimal::ZERO, |a, b| a + b);
    let actual: Decimal = items
        .iter()
        .map(|i| i.price * Decimal::from(i.quantity))
        .fold(Decimal::ZERO, |a, b| a + b);
    if expected != actual {
        // Totals drifted (a line was added between reads) — force a
        // refresh instead of placing a wrong total.
        return Err(CoreError::Conflict(
            "The basket changed — refresh and place again".into(),
        ));
    }

    // Build the combined order input (collection, counter payment).
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let lines: Vec<ecom_db::repositories::create_order_input::ItemLine<'static>> = items
        .iter()
        .map(|i| {
            (
                i.product_variant_id,
                leak(i.product_name.clone()),
                leak(i.variant_name.clone()),
                i.price,
                i.quantity,
                i.notes.as_deref().map(|n| leak(n.to_string())),
                i.extras.clone(),
            )
        })
        .collect();
    let order_number = format!(
        "{}-{}-{:04}",
        state.brand_config().brand.order_prefix,
        chrono::Utc::now().format("%Y%m%d"),
        rand::random::<u16>() % 10000
    );
    let input = CreateOrderInput {
        order_number: leak(order_number),
        email: leak(session.host_email.clone()),
        first_name: leak(if session.host_name.is_empty() {
            "Group".into()
        } else {
            session.host_name.clone()
        }),
        last_name: leak("Order".into()),
        phone: None,
        notes: Some(leak(format!("Group order {code}"))),
        gift_wrap: false,
        gift_message: None,
        subtotal: expected,
        shipping_cost: Decimal::ZERO,
        total: expected,
        shipping_insurance: false,
        consent_age: true,
        consent_research: true,
        consent_terms: true,
        consent_ads: false,
        insurance_fee: Decimal::ZERO,
        secure_token: Uuid::new_v4(),
        shipping_address: None,
        billing_address: None,
        user_id: None,
        apply_credit: false,
        payment_method: leak("counter".into()),
        vendor_id: Some(session.vendor_id),
        fulfilment_method: leak("collection".into()),
        locker_site_id: session.locker_site_id,
        scheduled_for: None,
        delivery_address: None,
        tip_amount: Decimal::ZERO,
        locale: leak("en".into()),
        display_currency: leak("GBP".into()),
        display_total: expected,
        fx_rate_locked: Decimal::ONE,
        fx_rate_locked_at: chrono::Utc::now(),
        fx_rate_source: leak("group_order".into()),
        fx_rate_lock_expires_at: chrono::Utc::now() + chrono::Duration::seconds(1800),
        items: Box::leak(lines.into_boxed_slice()),
        applied_promo: None,
        // Counter/collection path: no sitewide web promotion applies.
        auto_discount: Decimal::ZERO,
        referral_code: None,
        attribution: None,
    };

    let (order_id, order_number, token) = state
        .order_repo()
        .create_order_with_items(&input)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    // Reserve stock; on failure cancel the order and surface it.
    let reserve_items: Vec<crate::services::stock_service::ReserveItem> = items
        .iter()
        .map(|i| crate::services::stock_service::ReserveItem {
            variant_id: i.product_variant_id,
            quantity: i.quantity,
        })
        .collect();
    if let Err(_e) = state
        .stock_service()
        .reserve_for_order(order_id, &reserve_items)
        .await
    {
        let _ = state.order_repo().cancel(order_id).await;
        return Err(CoreError::BadRequest(
            "Insufficient stock for the combined basket — remove items and try again".into(),
        ));
    }

    // Claim the session (guarded transition). If another host request
    // won the race, cancel this duplicate order.
    let claimed = repo
        .mark_placed(session.id, order_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !claimed {
        let _ = state.order_repo().cancel(order_id).await;
        return Err(CoreError::Conflict("Already placed".into()));
    }

    crate::metrics_registry::record_order_created("counter", expected.try_into().unwrap_or(0.0));

    // Host confirmation email (lean, same family as the cancel email).
    if let Some(sender) = state.email_sender() {
        let subject = format!("Group order placed - {order_number}");
        let base = format!("https://{}", state.brand_config().brand.domain);
        let track_url = format!("{base}/app/orders/?token={token}");
        let display_name = if session.host_name.is_empty() {
            "there".to_string()
        } else {
            session.host_name.clone()
        };
        let html = format!(
            "<p>Hi {display_name},</p><p>Your group order <strong>{code}</strong> is in — \
             order <strong>{order_number}</strong>, total £{expected:.2}.</p>\
             <p>Track it: <a href=\"{track_url}\">order status</a></p>"
        );
        if let Err(e) = sender.send(&session.host_email, &subject, &html).await {
            tracing::warn!(error = %e, order_id = %order_id, "group order email failed");
        }
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "order_id": order_id,
        "order_number": order_number,
        "token": token,
        "total": expected,
    }))))
}

#[derive(Debug, Deserialize)]
pub struct CloseGroup {
    pub host_token: Uuid,
}

/// `POST /orders/group-sessions/{code}/cancel` — host cancels.
pub async fn cancel(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Json(body): Json<CloseGroup>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_group_order(&state)?;
    let repo = GroupOrderRepo::new(state.pool().clone());
    let session = open_session(&repo, &code).await?;
    if session.host_token != body.host_token {
        return Err(CoreError::Forbidden("Only the host can cancel".into()));
    }
    let closed = repo
        .close(session.id, "cancelled")
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !closed {
        return Err(CoreError::Conflict("Already closed".into()));
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "status": "cancelled" }),
    )))
}
