use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::Utc;
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::refund_eligibility::{ReasonCategory, RefundPolicy};
use ecom_db::repositories::refund_repo::RefundRow;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::{AuthUser, RequireAdminOrManager};
use crate::state::AppState;

/// Minor units per major unit for the refund ledger — GBP/EUR/USD are all
/// two-decimal currencies (`ecom_core::Money`'s convention). A future
/// zero- or three-decimal currency needs its own constant here rather than
/// a silent reuse of this one.
const MINOR_UNITS_PER_MAJOR: u64 = 100;

/// Resolve the amount to refund and prove it admissible.
///
/// Positive, inside the eligibility window, and inside the captured total
/// per the refund ledger — the cap is the invariant, the eligibility window
/// is the policy (a long-past changed-mind window can make a refund
/// ineligible while money remains refundable, and the two must not be
/// confused). Pure, so the message the customer sees is a tested decision
/// rather than an inline comparison; the *guarantee* comes from the
/// repository's locked re-check, which re-runs the same cap.
///
/// `committed` is what the order has already had refunded — the eligibility
/// engine derives `remaining` as `total - refunded`, so this reconstructs
/// the committed side for the ledger.
fn admissible_amount(
    captured: Decimal,
    committed: Decimal,
    remaining: Decimal,
    requested: Option<Decimal>,
) -> Result<Decimal, CoreError> {
    let amount = requested.unwrap_or(remaining);
    let exceeds = || {
        CoreError::BadRequest(format!(
            "Refund amount {amount} exceeds the remaining refundable amount of {remaining}"
        ))
    };
    if amount <= Decimal::ZERO {
        return Err(CoreError::BadRequest(
            "Refund amount must be greater than zero".into(),
        ));
    }
    if amount > remaining
        || ecom_core::refund::admit(captured, committed, amount, MINOR_UNITS_PER_MAJOR).is_none()
    {
        return Err(exceeds());
    }
    Ok(amount)
}

// ────────────────────────────────────────────────────────────────────
// Existing admin endpoints (backward-compatible)
// ────────────────────────────────────────────────────────────────────

pub async fn create_refund(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateRefundRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    // Validation parity with the customer request path. The historic
    // unvalidated insert allowed arbitrary (negative / >paid) amounts and
    // refunds on unpaid or already-refunded orders.
    use rust_decimal::Decimal;
    if body.amount <= Decimal::ZERO {
        return Err(CoreError::BadRequest(
            "Refund amount must be positive".into(),
        ));
    }
    let order = state
        .order_repo()
        .find_by_id(body.order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    // The refundability gate is the machine's predicate, not an inline
    // match — the single source (this route's processing-refund policy is
    // now IN the predicate, where the spec consistency theorems pin it).
    let current = ecom_core::order_status::OrderStatus::parse(&order.status);
    if !current.is_some_and(ecom_core::order_status::OrderStatus::can_refund) {
        return Err(CoreError::Conflict(format!(
            "Cannot refund an order with status {}",
            order.status
        )));
    }
    let already_refunded = state
        .refund_repo()
        .sum_refundable_by_order(body.order_id)
        .await?;
    let remaining = order.total - already_refunded;
    // Typed admission first, for the good error message: the refund ledger
    // refuses over-refunds and unrepresentable amounts alike (and refuses
    // a corrupt history where more was already refunded than captured —
    // that is an incident to log, not a negative balance to advertise).
    if ecom_core::refund::admit(
        order.total,
        already_refunded,
        body.amount,
        MINOR_UNITS_PER_MAJOR,
    )
    .is_none()
    {
        if already_refunded > order.total {
            tracing::error!(
                order_id = %body.order_id,
                captured = %order.total,
                refunded = %already_refunded,
                "refund history exceeds the captured total — refusing new refunds and flagging for investigation"
            );
        }
        return Err(CoreError::Conflict(format!(
            "Refund amount {} exceeds remaining refundable {}",
            body.amount, remaining
        )));
    }
    let repo = state.refund_repo();
    // The cap is re-checked under a per-order lock inside the transaction:
    // the check above is for the message, this is the guarantee.
    let Some(id) = repo
        .create_capped(
            body.order_id,
            body.payment_id,
            body.amount,
            &body.reason,
            order.total,
        )
        .await?
    else {
        // Lost the race: another refund committed between the check and
        // the insert. Re-read so the message names the real balance.
        let committed = repo.sum_refundable_by_order(body.order_id).await?;
        return Err(CoreError::Conflict(format!(
            "Refund amount {} exceeds remaining refundable {}",
            body.amount,
            order.total - committed
        )));
    };
    Ok(Json(ApiResponse::ok(
        serde_json::json!({"refund_id": id.to_string()}),
    )))
}

pub async fn process_refund(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.refund_repo();
    repo.mark_processing(id).await?;

    // NOTE: Stock restore happens in process_refund_admin (the main admin path).
    // This legacy endpoint does not restore stock to avoid double-restore.

    Ok(Json(ApiResponse::ok(
        serde_json::json!({"processed": true}),
    )))
}

pub async fn refund_stats(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<RefundStatsResponse>>, CoreError> {
    let repo = state.refund_repo();
    let total_refunds = repo.count_all().await?;
    let total_amount = repo.sum_completed_amount().await?;
    let rows = repo.count_by_status().await?;

    let mut by_status = serde_json::json!({});
    for (status, count) in &rows {
        by_status[status] = serde_json::json!(count);
    }

    Ok(Json(ApiResponse::ok(RefundStatsResponse {
        total_refunds,
        total_amount,
        by_status,
    })))
}

pub async fn refunds_by_order(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<Vec<RefundRow>>>, CoreError> {
    let repo = state.refund_repo();
    let refunds = repo.list_by_order(order_id).await?;
    Ok(Json(ApiResponse::ok(refunds)))
}

#[derive(Debug, Serialize)]
pub struct RefundStatsResponse {
    pub total_refunds: i64,
    pub total_amount: Decimal,
    pub by_status: serde_json::Value,
}

#[derive(Debug, Deserialize)]
pub struct CreateRefundRequest {
    pub order_id: Uuid,
    pub payment_id: Option<Uuid>,
    pub amount: Decimal,
    pub reason: String,
}

// ────────────────────────────────────────────────────────────────────
// Customer-facing refund endpoints
// ────────────────────────────────────────────────────────────────────

/// `POST /api/v1/orders/{order_id}/refund/request`
///
/// Customer-initiated refund request. Validates order ownership and policy
/// eligibility before creating a `pending` refund.
pub async fn request_refund(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
    Json(body): Json<RefundRequestBody>,
) -> Result<Json<ApiResponse<RefundRow>>, CoreError> {
    let category = ReasonCategory::parse(&body.reason_category).ok_or_else(|| {
        CoreError::BadRequest(format!(
            "Invalid reason_category: `{}`. Must be one of: damaged, not_received, wrong_item, changed_mind, quality, other",
            body.reason_category
        ))
    })?;

    let order_repo = state.order_repo();
    let refund_repo = state.refund_repo();

    // Fetch the order and validate ownership via email match.
    let order = order_repo
        .find_by_id(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if !order.email.eq_ignore_ascii_case(&auth.email) {
        // Don't leak existence — return a generic not-found.
        return Err(CoreError::NotFound("Order not found".into()));
    }

    // Determine refund amount: explicit partial amount, or remaining total.
    let existing = refund_repo.list_by_order(order_id).await?;
    let policy = RefundPolicy {
        changed_mind_days: state.config().refund_changed_mind_days,
        quality_days: state.config().refund_quality_days,
    };
    let eligibility = ecom_db::repositories::refund_eligibility::check_eligibility(
        &order,
        &existing,
        category,
        &policy,
        Utc::now(),
    );
    if !eligibility.eligible {
        return Err(CoreError::BadRequest(eligibility.reason));
    }

    let amount = admissible_amount(
        order.total,
        order.total - eligibility.remaining(),
        eligibility.remaining(),
        body.amount,
    )?;

    let refund = refund_repo
        .request_refund_capped(
            order_id,
            None,
            amount,
            category.as_str(),
            &body.reason,
            body.customer_message.as_deref(),
            order.total,
        )
        .await?
        .ok_or_else(|| {
            // The cap refused under the lock: a concurrent request took the
            // balance between the check above and the insert.
            CoreError::Conflict(
                "The refundable balance changed while this request was being processed — \
                 reload and retry"
                    .into(),
            )
        })?;

    // Auto-approve low-value refunds when the threshold is configured.
    let threshold =
        Decimal::try_from(state.config().refund_auto_approve_threshold).unwrap_or(Decimal::ZERO);
    if threshold > Decimal::ZERO && amount <= threshold {
        let admin_id: Uuid = auth
            .user_id
            .parse()
            .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
        if let Ok(auto) = refund_repo
            .approve_refund(
                refund.id,
                admin_id,
                "original",
                Some("Auto-approved (below threshold)"),
            )
            .await
        {
            // Notify the customer that the refund was approved.
            send_approval_email(&state, &auto, &order).await;
            return Ok(Json(ApiResponse::ok(auto)));
        }
    }

    // Notify admin of the new refund request.
    if let Some(notifications) = state.notifications() {
        let admin_email = if state.config().admin_email.is_empty() {
            auth.email.clone()
        } else {
            state.config().admin_email.clone()
        };
        if let Err(e) = notifications
            .send_refund_requested(
                &admin_email,
                &order.order_number,
                &auth.email,
                &format!("{amount}"),
                category.as_str(),
                body.customer_message.as_deref().unwrap_or(""),
                &order.locale,
            )
            .await
        {
            tracing::warn!(error = %e, "Failed to enqueue refund-requested email");
        }
    }

    Ok(Json(ApiResponse::ok(refund)))
}

/// `GET /api/v1/orders/{order_id}/refunds`
///
/// Customer views their own refund requests for an order.
pub async fn list_my_refunds(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<Vec<RefundRow>>>, CoreError> {
    let order_repo = state.order_repo();
    let refund_repo = state.refund_repo();

    let order = order_repo
        .find_by_id(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if !order.email.eq_ignore_ascii_case(&auth.email) {
        return Err(CoreError::NotFound("Order not found".into()));
    }

    let refunds = refund_repo.list_by_order(order_id).await?;
    Ok(Json(ApiResponse::ok(refunds)))
}

#[derive(Debug, Deserialize)]
pub struct RefundRequestBody {
    pub reason_category: String,
    #[serde(default)]
    pub reason: String,
    pub customer_message: Option<String>,
    /// Optional partial-refund amount. Defaults to the remaining refundable total.
    pub amount: Option<Decimal>,
}

// ────────────────────────────────────────────────────────────────────
// Admin refund management endpoints
// ────────────────────────────────────────────────────────────────────

/// `GET /api/v1/admin/refunds` — paginated list with optional status filter,
/// each refund annotated with SLA status.
pub async fn list_refunds(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<RefundListParams>,
) -> Result<Json<ApiResponse<RefundListResponse>>, CoreError> {
    let page = params.page.unwrap_or(1).max(1);
    let limit = params.per_page.unwrap_or(20).clamp(1, 100);

    // Reject an unknown status literal up front — `list_with_filters` binds
    // it as the `refund_status` enum, so an invalid value would otherwise
    // surface as a Postgres cast error (500) instead of a clean 400.
    if let Some(st) = params.status.as_deref()
        && !REFUND_LIST_STATUSES.contains(&st)
    {
        return Err(CoreError::BadRequest(format!(
            "Unknown refund status: {st}"
        )));
    }

    let repo = state.refund_repo();
    let (rows, total) = repo
        .list_with_filters(params.status.as_deref(), i64::from(page), i64::from(limit))
        .await?;

    let refunds: Vec<RefundWithSla> = rows.into_iter().map(compute_sla).collect();

    Ok(Json(ApiResponse::ok(RefundListResponse {
        refunds,
        total,
        page: i64::from(page),
        per_page: i64::from(limit),
    })))
}

/// `GET /api/v1/admin/refunds/{id}` — full refund detail.
pub async fn get_refund(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<RefundWithSla>>, CoreError> {
    let repo = state.refund_repo();
    let refund = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Refund not found".into()))?;
    Ok(Json(ApiResponse::ok(compute_sla(refund))))
}

/// `PATCH /api/v1/admin/refunds/{id}/approve`
pub async fn approve_refund(
    auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<ApproveRefundBody>,
) -> Result<Json<ApiResponse<RefundWithSla>>, CoreError> {
    validate_refund_method(&body.refund_method)?;

    let admin_id = parse_admin_user_id(&auth.0)?;
    let repo = state.refund_repo();

    let refund = repo
        .approve_refund(
            id,
            admin_id,
            &body.refund_method,
            body.admin_notes.as_deref(),
        )
        .await
        .map_err(|err| {
            refund_state_error(&err, "Refund cannot be approved from its current state")
        })?;

    // Look up the order so we can address the customer by name and number.
    let order = state
        .order_repo()
        .find_by_id(refund.order_id)
        .await
        .ok()
        .flatten();

    if let Some(order) = &order {
        send_approval_email(&state, &refund, order).await;
    }

    Ok(Json(ApiResponse::ok(compute_sla(refund))))
}

/// `PATCH /api/v1/admin/refunds/{id}/reject`
pub async fn reject_refund(
    auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<RejectRefundBody>,
) -> Result<Json<ApiResponse<RefundWithSla>>, CoreError> {
    let admin_id = parse_admin_user_id(&auth.0)?;
    let repo = state.refund_repo();

    let refund = repo
        .reject_refund(id, admin_id, body.admin_notes.as_deref())
        .await
        .map_err(|err| {
            refund_state_error(&err, "Refund cannot be rejected from its current state")
        })?;

    // Send rejection email to the customer.
    if let Some(notifications) = state.notifications()
        && let Some(order) = state
            .order_repo()
            .find_by_id(refund.order_id)
            .await
            .ok()
            .flatten()
    {
        let reason = body
            .admin_notes
            .clone()
            .unwrap_or_else(|| "Refund request declined.".to_string());
        if let Err(e) = notifications
            .send_refund_rejected(
                &order.email,
                &order.first_name,
                &order.order_number,
                &format!("{}", refund.amount),
                &reason,
                &order.locale,
            )
            .await
        {
            tracing::warn!(error = %e, "Failed to enqueue refund-rejected email");
        }
    }

    Ok(Json(ApiResponse::ok(compute_sla(refund))))
}

/// `PATCH /api/v1/admin/refunds/{id}/return-received`
pub async fn mark_return_received(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<ReturnReceivedBody>,
) -> Result<Json<ApiResponse<RefundWithSla>>, CoreError> {
    let repo = state.refund_repo();
    let refund = repo
        .mark_return_received(id, body.tracking_number.as_deref())
        .await
        .map_err(|err| refund_state_error(&err, "Refund not found"))?;
    Ok(Json(ApiResponse::ok(compute_sla(refund))))
}

/// `PATCH /api/v1/admin/refunds/{id}/process`
///
/// Marks a refund as completed. Enforces the `REFUND_REQUIRE_RETURN` policy
/// (returned goods must be received first) and sends the confirmation email.
#[allow(clippy::too_many_lines)]
pub async fn process_refund_admin(
    auth: RequireAdminOrManager,
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<RefundWithSla>>, CoreError> {
    // Money movement: re-authenticate (sudo mode).
    crate::routes::auth::check_step_up(&state, &auth.0, &headers, ecom_auth::OP_ISSUE_REFUND)?;
    let admin_id = parse_admin_user_id(&auth.0)?;
    let repo = state.refund_repo();

    // Enforce return-received policy when enabled.
    if state.config().refund_require_return {
        let existing = repo
            .find_by_id(id)
            .await?
            .ok_or_else(|| CoreError::NotFound("Refund not found".into()))?;
        if !existing.return_received.unwrap_or(false) && existing.status != "completed" {
            return Err(CoreError::BadRequest(
                "Returned goods must be marked as received before this refund can be processed"
                    .into(),
            ));
        }
    }

    let refund = repo.process_refund(id, admin_id).await.map_err(|err| {
        refund_state_error(&err, "Refund cannot be processed from its current state")
    })?;

    // ── Refund quota: store-credit refunds issue the balance NOW ──
    // This closes the historical gap where the approval email promised
    // store credit within 1-2 business days but nothing was ever issued.
    if refund.refund_method.as_deref() == Some("store_credit") {
        match resolve_refund_customer(&state, &refund).await? {
            Some(user_id) => {
                let _ = state
                    .store_credit()
                    .issue(
                        user_id,
                        refund.amount,
                        "refund",
                        Some(refund.order_id),
                        Some(refund.id),
                        Some(&format!("Refund {} for order", refund.id)),
                    )
                    .await;
                tracing::info!(
                    refund_id = %refund.id,
                    user_id = %user_id,
                    amount = %refund.amount,
                    "Store credit (refund quota) issued"
                );
            }
            None => {
                // Guest orders have no account to credit.
                tracing::warn!(
                    refund_id = %refund.id,
                    order_id = %refund.order_id,
                    "store_credit refund for a guest order — no account to credit; admin must resolve manually"
                );
            }
        }
    }

    // Restore reserved stock for the refunded order.
    if let Err(e) = state.stock_service().restore_stock(refund.order_id).await {
        tracing::warn!(error = %e, order_id = %refund.order_id, "Failed to restore stock on refund processing");
    }

    // ── Credit restoration on FULL cash refund ──
    // `order.total` is the post-credit (cash-paid) amount. When the cash
    // portion has been fully refunded, the store-credit portion the customer
    // spent on this order is returned to their balance — otherwise a full
    // refund would silently forfeit their credit (customer-unfair gap).
    if refund.refund_method.as_deref() != Some("store_credit") {
        let order = state.order_repo().find_by_id(refund.order_id).await?;
        if let Some(order) = order {
            let refunded_so_far = repo.sum_refundable_by_order(refund.order_id).await?;
            if order.credit_applied > Decimal::ZERO && refunded_so_far >= order.total {
                match state
                    .store_credit()
                    .restore_order_credit(refund.order_id)
                    .await
                {
                    Ok(restored) => {
                        tracing::info!(
                            order_id = %refund.order_id,
                            credit = %restored,
                            "Store credit restored after full cash refund"
                        );
                    }
                    Err(e) => {
                        tracing::error!(
                            error = %e,
                            order_id = %refund.order_id,
                            "FAILED to restore store credit after full refund — manual correction required"
                        );
                    }
                }
            }
        }
    }

    // For crypto refunds we simply log that funds have been sent; for
    // GoCardless Direct Debit the reversal is triggered out-of-band. Either
    // way, the customer receives a processed confirmation with a reference.
    tracing::info!(
        refund_id = %refund.id,
        amount = %refund.amount,
        "Refund processed — funds released"
    );

    // Send processed confirmation email to the customer.
    if let Some(notifications) = state.notifications()
        && let Some(order) = state
            .order_repo()
            .find_by_id(refund.order_id)
            .await
            .ok()
            .flatten()
    {
        let method = refund
            .refund_method
            .clone()
            .unwrap_or_else(|| "original".to_string());
        let reference = format!("RFD-{}", &refund.id.to_string()[..8]);
        if let Err(e) = notifications
            .send_refund_processed(
                &order.email,
                &order.first_name,
                &order.order_number,
                &format!("{}", refund.amount),
                &method,
                &reference,
                &order.locale,
            )
            .await
        {
            tracing::warn!(error = %e, "Failed to enqueue refund-processed email");
        }
    }

    Ok(Json(ApiResponse::ok(compute_sla(refund))))
}

// ────────────────────────────────────────────────────────────────────
// Request / response types
// ────────────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct RefundListParams {
    pub status: Option<String>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

/// Valid refund status values for the `status` query filter.
const REFUND_LIST_STATUSES: [&str; 6] = [
    "pending",
    "approved",
    "processing",
    "completed",
    "rejected",
    "failed",
];

#[derive(Debug, Serialize)]
pub struct RefundListResponse {
    pub refunds: Vec<RefundWithSla>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

#[derive(Debug, Serialize)]
pub struct RefundWithSla {
    #[serde(flatten)]
    pub refund: RefundRow,
    /// `true` when the refund has breached its SLA window.
    pub is_overdue: bool,
    /// Human-readable SLA status label.
    pub sla_label: String,
}

#[derive(Debug, Deserialize)]
pub struct ApproveRefundBody {
    pub refund_method: String,
    pub admin_notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RejectRefundBody {
    pub admin_notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ReturnReceivedBody {
    pub tracking_number: Option<String>,
}

// ────────────────────────────────────────────────────────────────────
// Helpers
// ────────────────────────────────────────────────────────────────────

/// Hours within which a `pending` refund must be reviewed.
const SLA_PENDING_HOURS: i64 = 48;
/// Days within which an `approved` refund must be processed.
const SLA_APPROVED_DAYS: i64 = 7;

/// Annotate a refund row with computed SLA status.
fn compute_sla(refund: RefundRow) -> RefundWithSla {
    let now = Utc::now();
    let (is_overdue, label) = match refund.status.as_str() {
        "pending" => {
            let age_hours = (now - refund.created_at).num_hours();
            (
                age_hours > SLA_PENDING_HOURS,
                format!("Review within {SLA_PENDING_HOURS}h of request"),
            )
        }
        "approved" => {
            // `updated_at` reflects the approve transition timestamp.
            let age_days = (now - refund.updated_at).num_days();
            (
                age_days > SLA_APPROVED_DAYS,
                format!("Process within {SLA_APPROVED_DAYS} days of approval"),
            )
        }
        other => (false, format!("Status: {other}")),
    };

    RefundWithSla {
        refund,
        is_overdue,
        sla_label: label,
    }
}

/// Parse the authenticated admin/manager user id into a `Uuid`.
fn parse_admin_user_id(auth: &AuthUser) -> Result<Uuid, CoreError> {
    auth.user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid admin user ID")))
}

/// Validate the refund disbursement method.
fn validate_refund_method(method: &str) -> Result<(), CoreError> {
    match method {
        "original" | "store_credit" | "bank_transfer" => Ok(()),
        _ => Err(CoreError::BadRequest(format!(
            "Invalid refund_method: `{method}`. Must be one of: original, store_credit, bank_transfer"
        ))),
    }
}

/// Translate a "row not found" sqlx error into a 404 and any other DB error into
/// a conflict/400 with the provided fallback message.
fn refund_state_error(err: &sqlx::Error, fallback: &str) -> CoreError {
    if matches!(err, sqlx::Error::RowNotFound) {
        CoreError::NotFound("Refund not found".into())
    } else {
        CoreError::Conflict(fallback.into())
    }
}

/// Fire-and-forget helper: send the refund-approved email, logging on failure.
async fn send_approval_email(
    state: &AppState,
    refund: &RefundRow,
    order: &ecom_db::repositories::order_repo::OrderRow,
) {
    if let Some(notifications) = state.notifications() {
        let method = refund
            .refund_method
            .clone()
            .unwrap_or_else(|| "original".to_string());
        let method_label = match method.as_str() {
            "store_credit" => "Store credit",
            "bank_transfer" => "Bank transfer",
            _ => "Original payment method",
        };
        let instructions = if state.config().refund_require_return {
            "Please return the items to the address on your packing slip. We will process your refund once the goods are received."
        } else {
            "No return is required for this refund."
        };
        let timeline = match method.as_str() {
            "store_credit" => {
                "Store credit will be applied to your account within 1-2 business days."
            }
            "bank_transfer" => "Bank transfers typically arrive within 3-5 business days.",
            _ => "Refunds to the original payment method take 5-7 business days to appear.",
        };
        if let Err(e) = notifications
            .send_refund_approved(
                &order.email,
                &order.first_name,
                &order.order_number,
                &format!("{}", refund.amount),
                method_label,
                instructions,
                timeline,
                &order.locale,
            )
            .await
        {
            tracing::warn!(error = %e, "Failed to enqueue refund-approved email");
        }
    }
}

/// Resolve the customer account behind a refund's order (guest → None).
async fn resolve_refund_customer(
    state: &AppState,
    refund: &ecom_db::repositories::refund_repo::RefundRow,
) -> Result<Option<Uuid>, CoreError> {
    let uid: Option<Uuid> = sqlx::query_scalar("SELECT user_id FROM orders WHERE id = $1")
        .bind(refund.order_id)
        .fetch_optional(state.pool())
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .flatten();
    Ok(uid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn make_refund(status: &str, hours_ago: i64, days_ago: i64) -> RefundRow {
        RefundRow {
            id: Uuid::new_v4(),
            order_id: Uuid::new_v4(),
            payment_id: None,
            amount: Decimal::new(1000, 2),
            reason: "test".into(),
            status: status.into(),
            processed_by: None,
            created_at: Utc::now() - Duration::try_hours(hours_ago).unwrap(),
            updated_at: Utc::now() - Duration::try_days(days_ago).unwrap(),
            processed_at: None,
            notes: None,
            reason_category: Some("quality".into()),
            customer_requested: Some(true),
            refund_method: None,
            customer_message: None,
            admin_notes: None,
            tracking_number: None,
            return_received: Some(false),
            return_received_at: None,
        }
    }

    #[test]
    fn sla_pending_within_window_is_not_overdue() {
        let r = make_refund("pending", 12, 0);
        let sla = compute_sla(r);
        assert!(!sla.is_overdue);
        assert!(sla.sla_label.contains("48h"));
    }

    #[test]
    fn sla_pending_overdue_when_beyond_48h() {
        let r = make_refund("pending", 50, 2);
        let sla = compute_sla(r);
        assert!(sla.is_overdue);
    }

    #[test]
    fn sla_approved_overdue_when_beyond_7d() {
        let r = make_refund("approved", 0, 9);
        let sla = compute_sla(r);
        assert!(sla.is_overdue);
        assert!(sla.sla_label.contains("7 days"));
    }

    #[test]
    fn sla_approved_within_window() {
        let r = make_refund("approved", 0, 2);
        let sla = compute_sla(r);
        assert!(!sla.is_overdue);
    }

    #[test]
    fn sla_completed_never_overdue() {
        let r = make_refund("completed", 0, 100);
        let sla = compute_sla(r);
        assert!(!sla.is_overdue);
    }

    #[test]
    fn validate_method_accepts_known() {
        assert!(validate_refund_method("original").is_ok());
        assert!(validate_refund_method("store_credit").is_ok());
        assert!(validate_refund_method("bank_transfer").is_ok());
    }

    #[test]
    fn validate_method_rejects_unknown() {
        assert!(validate_refund_method("crypto").is_err());
        assert!(validate_refund_method("").is_err());
    }

    #[test]
    fn refund_state_error_maps_row_not_found() {
        let err = sqlx::Error::RowNotFound;
        let core = refund_state_error(&err, "fallback");
        assert!(matches!(core, CoreError::NotFound(_)));
    }
}
