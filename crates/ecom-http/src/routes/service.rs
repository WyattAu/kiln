#![cfg(feature = "service")]

//! Trade-services routes — resources, quotes, derived availability,
//! self-service booking.
//!
//! - `POST /api/v1/admin/service/resources` — create a crew/individual/vehicle
//! - `GET  /api/v1/admin/service/resources` — list them
//! - `PUT  /api/v1/admin/service/resources/{id}/hours` — replace weekly hours
//! - `POST /api/v1/admin/service/quotes` — create a draft quote (lines priced here)
//! - `POST /api/v1/admin/service/quotes/{id}/send` — issue to customer (writes the revision snapshot)
//! - `POST /api/v1/admin/service/quotes/{id}/accept` — accept on the customer's behalf
//! - `GET  /api/v1/admin/service/jobs` — recent jobs
//! - `GET  /api/v1/service/resources/{id}/slots` — derived bookable windows (public)
//! - `POST /api/v1/service/quotes/{id}/book` — self-service booking (public; claims via the DB exclusion constraint)
//!
//! Admin endpoints require admin/manager auth. The two public endpoints
//! are the self-booking surface from the design doc; booking is bound
//! to an unguessable quote UUID for the pilot.
//!
//! Tenancy + gating mirror the delivery vertical: this whole module
//! compiles out without the `service` Cargo feature, and every handler
//! also checks `features.service_ops` at runtime — an off flag 404s
//! even in a service-enabled build.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Utc};
use ecom_core::{ApiResponse, CoreError};
use ops_service::schedule::{self, Window};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

/// Minimum bookable job length. A real trade brand tunes this via
/// config at the wiring step; 2h is the honest pilot default.
const MIN_JOB_DURATION: chrono::Duration = chrono::Duration::hours(2);

/// Lead time between "now" and the earliest bookable slot.
const LEAD_TIME: chrono::Duration = chrono::Duration::hours(24);

/// Maximum days per slots query (bounded scanning).
const MAX_SLOT_DAYS: i64 = 14;

fn require_service_ops(state: &AppState) -> Result<(), CoreError> {
    if state.brand_config().features.service_ops {
        Ok(())
    } else {
        Err(CoreError::NotFound(
            "service endpoints require the service_ops feature".into(),
        ))
    }
}

// ── Local-timezone localization ─────────────────────────────────────

/// UTC instant of local `date + time`, where local = UTC + `offset_hours`.
fn local_to_utc(date: NaiveDate, time: NaiveTime, offset_hours: i64) -> DateTime<Utc> {
    date.and_time(time).and_utc() - chrono::Duration::hours(offset_hours)
}

/// Build the UTC working windows for `date` from the resource's weekly
/// hours (0 = Sunday … 6 = Saturday, `HH:MM` local). Empty when the
/// resource does not work that weekday.
fn working_windows_for_day(
    date: NaiveDate,
    offset_hours: i64,
    hours: &[ops_service::schema::ResourceHourRow],
) -> Vec<Window> {
    // chrono: num_days_from_sunday gives 0=Sunday…6=Saturday.
    let weekday = i32::try_from(date.weekday().num_days_from_sunday()).expect("weekday fits i32");
    hours
        .iter()
        .filter(|h| h.weekday == weekday)
        .filter_map(|h| {
            Window::new(
                local_to_utc(date, h.starts_at, offset_hours),
                local_to_utc(date, h.ends_at, offset_hours),
            )
            .map_or_else(
                |_| {
                    tracing::warn!(date = %date, ?h,
                        "resource_hours window ends before it starts — skipping");
                    None
                },
                Some,
            )
        })
        .collect()
}

/// The UTC midnight anchoring local `date` (local = UTC + offset).
fn local_midnight_utc(date: NaiveDate, offset_hours: i64) -> DateTime<Utc> {
    local_to_utc(date, NaiveTime::MIN, offset_hours)
}

// ── Admin: resources ────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreateResourceRequest {
    pub name: String,
    /// `crew | individual | vehicle`.
    pub kind: Option<String>,
}

/// POST /api/v1/admin/service/resources
pub async fn create_resource(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateResourceRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_service_ops(&state)?;
    let kind = body.kind.unwrap_or_else(|| "crew".into());
    if !matches!(kind.as_str(), "crew" | "individual" | "vehicle") {
        return Err(CoreError::BadRequest(
            "kind must be crew, individual, or vehicle".into(),
        ));
    }
    let id = ops_service::schema::create_resource(state.pool(), &body.name, &kind)
        .await
        .map_err(CoreError::from)?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "id": id }))))
}

/// GET /api/v1/admin/service/resources
pub async fn list_resources(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<ops_service::schema::ResourceRow>>>, CoreError> {
    require_service_ops(&state)?;
    let rows = ops_service::schema::list_resources(state.pool())
        .await
        .map_err(CoreError::from)?;
    Ok(Json(ApiResponse::ok(rows)))
}

#[derive(Debug, Deserialize)]
pub struct SetHoursEntry {
    /// 0 = Sunday … 6 = Saturday.
    pub weekday: i32,
    /// Local window start, `HH:MM`.
    pub starts_at: String,
    /// Local window end, `HH:MM`.
    pub ends_at: String,
}

#[derive(Debug, Deserialize)]
pub struct SetHoursRequest {
    /// Full replacement weekly schedule.
    pub hours: Vec<SetHoursEntry>,
}

/// PUT /api/v1/admin/service/resources/{id}/hours
pub async fn set_hours(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(resource_id): Path<Uuid>,
    Json(body): Json<SetHoursRequest>,
) -> Result<StatusCode, CoreError> {
    require_service_ops(&state)?;
    let mut hours = Vec::with_capacity(body.hours.len());
    for entry in &body.hours {
        if !(0..=6).contains(&entry.weekday) {
            return Err(CoreError::BadRequest(
                "weekday must be 0-6 (0=Sunday)".into(),
            ));
        }
        let parse_time = |s: &str, field: &str| {
            NaiveTime::parse_from_str(s, "%H:%M")
                .map_err(|_| CoreError::BadRequest(format!("invalid {field} {s:?} (want HH:MM)")))
        };
        hours.push(ops_service::schema::ResourceHourRow {
            weekday: entry.weekday,
            starts_at: parse_time(&entry.starts_at, "starts_at")?,
            ends_at: parse_time(&entry.ends_at, "ends_at")?,
        });
    }
    ops_service::schema::set_resource_hours(state.pool(), resource_id, &hours)
        .await
        .map_err(CoreError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

// ── Admin: quotes ───────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreateQuoteRequest {
    pub email: String,
    pub user_id: Option<Uuid>,
    /// Inclusive last-valid day, `YYYY-MM-DD`.
    pub valid_until: Option<NaiveDate>,
    pub lines: Vec<QuoteLineIn>,
}

#[derive(Debug, Deserialize)]
pub struct QuoteLineIn {
    /// `labour | material`.
    pub kind: String,
    /// Catalogue variant (material lines only).
    pub product_variant_id: Option<Uuid>,
    pub description: String,
    /// Hours or count, 2dp string (e.g. "1.25").
    pub quantity: String,
    /// Unit price, 2dp string (e.g. "45.50").
    pub unit_price: String,
}

fn parse_decimal(s: &str, field: &str) -> Result<Decimal, CoreError> {
    s.parse::<Decimal>()
        .map_err(|_| CoreError::BadRequest(format!("invalid {field}: {s:?}")))
}

/// POST /api/v1/admin/service/quotes — create a draft; totals computed
/// server-side through `Money` (never trust client totals).
pub async fn create_quote(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateQuoteRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_service_ops(&state)?;
    if body.lines.is_empty() {
        return Err(CoreError::BadRequest(
            "quote needs at least one line".into(),
        ));
    }
    let mut lines: Vec<ops_service::quote::QuoteLine> = Vec::with_capacity(body.lines.len());
    for line in &body.lines {
        if !matches!(line.kind.as_str(), "labour" | "material") {
            return Err(CoreError::BadRequest(
                "line kind must be labour or material".into(),
            ));
        }
        if line.kind == "labour" && line.product_variant_id.is_some() {
            return Err(CoreError::BadRequest(
                "labour lines cannot reference a product variant".into(),
            ));
        }
        lines.push(ops_service::quote::QuoteLine {
            kind: if line.kind == "labour" {
                ops_service::quote::QuoteLineKind::Labour
            } else {
                ops_service::quote::QuoteLineKind::Material
            },
            product_variant_id: line.product_variant_id,
            description: line.description.clone(),
            quantity: parse_decimal(&line.quantity, "quantity")?,
            unit_price: ecom_core::Money::from_decimal(parse_decimal(
                &line.unit_price,
                "unit_price",
            )?),
        });
    }
    let subtotal = ops_service::quote::quote_subtotal(&lines)
        .map_err(|e| CoreError::BadRequest(format!("quote math rejected a line: {e:?}")))?;

    let number = format!("Q-{}", Uuid::now_v7().simple());
    let rows: Vec<ops_service::schema::NewQuoteLine> = lines
        .iter()
        .map(|computed| ops_service::schema::NewQuoteLine {
            kind: computed.kind.as_str().to_string(),
            product_variant_id: computed.product_variant_id,
            description: computed.description.clone(),
            quantity: computed.quantity,
            unit_price: computed.unit_price.as_decimal(),
            line_total: computed.line_total().expect("validated above").as_decimal(),
        })
        .collect();
    let new_quote = ops_service::schema::NewQuote {
        number: number.clone(),
        user_id: body.user_id,
        email: body.email.clone(),
        valid_until: body.valid_until,
        subtotal: subtotal.as_decimal(),
        // Tax computation lands with the invoice hand-off; today total == subtotal.
        total: subtotal.as_decimal(),
    };
    let id = ops_service::schema::insert_quote(state.pool(), &new_quote, &rows)
        .await
        .map_err(CoreError::from)?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": id, "number": number, "subtotal": subtotal.as_decimal(),
    }))))
}

/// POST /api/v1/admin/service/quotes/{id}/send — transition + snapshot
/// the lines so the sent document is reconstructible forever.
pub async fn send_quote(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(quote_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_service_ops(&state)?;
    let lines = ops_service::schema::get_quote_lines(state.pool(), quote_id)
        .await
        .map_err(CoreError::from)?;
    let snapshot = serde_json::to_value(&lines)
        .map_err(|e| CoreError::from(anyhow::anyhow!("snapshot render: {e}")))?;
    // Revision numbering is per-quote; the unique (quote_id, revision)
    // pair makes concurrent sends impossible past the first.
    let revision = ops_service::quote::next_revision(None);
    ops_service::schema::insert_quote_revision(state.pool(), quote_id, revision, snapshot)
        .await
        .map_err(CoreError::from)?;
    let sent = ops_service::schema::transition_quote(
        state.pool(),
        quote_id,
        ops_service::quote::QuoteStatus::Sent,
    )
    .await
    .map_err(CoreError::from)?;
    if !sent {
        return Err(CoreError::Conflict("quote is not in draft state".into()));
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": quote_id, "status": "sent", "revision": revision,
    }))))
}

/// POST /api/v1/admin/service/quotes/{id}/accept — accept on the
/// customer's behalf (phone/email orders).
pub async fn accept_quote(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(quote_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_service_ops(&state)?;
    let accepted = ops_service::schema::transition_quote(
        state.pool(),
        quote_id,
        ops_service::quote::QuoteStatus::Accepted,
    )
    .await
    .map_err(CoreError::from)?;
    if !accepted {
        return Err(CoreError::Conflict("quote is not in sent state".into()));
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": quote_id, "status": "accepted",
    }))))
}

/// GET /api/v1/admin/service/jobs?limit=50
pub async fn list_jobs(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<std::collections::HashMap<String, i64>>,
) -> Result<Json<ApiResponse<Vec<ops_service::schema::JobRow>>>, CoreError> {
    require_service_ops(&state)?;
    let limit = params.get("limit").copied().unwrap_or(50).clamp(1, 200);
    let rows = ops_service::schema::list_jobs(state.pool(), limit)
        .await
        .map_err(CoreError::from)?;
    Ok(Json(ApiResponse::ok(rows)))
}

// ── Admin: billing hand-off (deposit / balance collection) ──────────

#[derive(Debug, Deserialize)]
pub struct StageRequest {
    /// `deposit` or `balance`.
    pub stage: String,
}

fn parse_stage(stage: &str) -> Result<ops_service::billing::BillingStage, CoreError> {
    match stage {
        "deposit" => Ok(ops_service::billing::BillingStage::Deposit),
        "balance" => Ok(ops_service::billing::BillingStage::Balance),
        _ => Err(CoreError::BadRequest(
            "stage must be deposit or balance".into(),
        )),
    }
}

/// POST /api/v1/admin/service/jobs/{id}/payment-order — create (once)
/// the engine order carrying a stage's amount. Idempotent: a stage
/// already linked to an order returns the existing one. The order is
/// born `pending_payment`; settle it through any rail or the
/// confirm-stage endpoint below.
pub async fn create_payment_order(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(job_id): Path<Uuid>,
    Json(body): Json<StageRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    use ops_service::billing::BillingStage;
    require_service_ops(&state)?;
    let billing_stage = parse_stage(&body.stage)?;
    let billing = ops_service::schema::job_billing(state.pool(), job_id)
        .await
        .map_err(CoreError::from)?
        .ok_or_else(|| CoreError::NotFound("job not found".into()))?;
    let existing = match billing_stage {
        BillingStage::Deposit => billing.deposit_order_id,
        BillingStage::Balance => billing.balance_order_id,
    };
    if let Some(order_id) = existing {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "job_id": job_id, "stage": billing_stage.as_str(), "order_id": order_id,
            "existing": true,
        }))));
    }
    if billing.email.is_empty() {
        return Err(CoreError::BadRequest(
            "job has no customer email (create it from a quote with an email)".into(),
        ));
    }
    let amount = match billing_stage {
        BillingStage::Deposit => billing.deposit_due,
        BillingStage::Balance => billing.balance_due,
    };
    let order_number = format!(
        "{}JOB-{}",
        state.brand_config().brand.order_prefix,
        Uuid::now_v7().simple()
    );
    let order_id = ops_service::schema::create_job_stage_order(
        state.pool(),
        job_id,
        billing_stage,
        &order_number,
        &billing.email,
        amount,
    )
    .await
    .map_err(CoreError::from)?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "job_id": job_id, "stage": billing_stage.as_str(),
        "order_id": order_id, "order_number": order_number,
        "amount": amount, "existing": false,
    }))))
}

/// POST /api/v1/admin/service/jobs/{id}/confirm-stage — human-verified
/// funds received (bank transfer, cash): run the standard confirmation
/// pipeline on the stage order, record the timestamp, and on balance
/// confirmation advance the job to `invoiced`. Idempotent per order —
/// a second confirm no-ops at the pipeline.
pub async fn confirm_stage(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(job_id): Path<Uuid>,
    Json(body): Json<StageRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    use ops_service::billing::BillingStage;
    require_service_ops(&state)?;
    let billing_stage = parse_stage(&body.stage)?;
    let billing = ops_service::schema::job_billing(state.pool(), job_id)
        .await
        .map_err(CoreError::from)?
        .ok_or_else(|| CoreError::NotFound("job not found".into()))?;
    let order_id = match billing_stage {
        BillingStage::Deposit => billing.deposit_order_id,
        BillingStage::Balance => billing.balance_order_id,
    }
    .ok_or_else(|| {
        CoreError::BadRequest(format!(
            "no {} order yet — create it first",
            billing_stage.as_str()
        ))
    })?;
    let already_paid = match billing_stage {
        BillingStage::Deposit => billing.deposit_paid_at.is_some(),
        BillingStage::Balance => billing.balance_paid_at.is_some(),
    };
    if !already_paid {
        // Admin-verified funds: FX drift is log-only here.
        crate::services::payment_pipeline::confirm_payment_allow_drift(&state, order_id, "manual")
            .await?;
        ops_service::schema::mark_job_stage_paid(state.pool(), job_id, billing_stage)
            .await
            .map_err(CoreError::from)?;
    }
    let job_status = if billing_stage == BillingStage::Balance
        && ops_service::schema::transition_job(
            state.pool(),
            job_id,
            ops_service::job::JobStatus::Invoiced,
        )
        .await
        .map_err(CoreError::from)?
    {
        "invoiced".to_string()
    } else {
        billing.status.clone()
    };
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "job_id": job_id, "stage": billing_stage.as_str(),
        "order_id": order_id, "already_paid": already_paid,
        "job_status": job_status,
    }))))
}

// ── Public: availability + self-service booking ─────────────────────

#[derive(Debug, Deserialize)]
pub struct SlotsQuery {
    /// First local date, `YYYY-MM-DD`.
    pub date: NaiveDate,
    /// Brand timezone offset from UTC, hours (local = UTC + offset).
    pub tz_offset: Option<i64>,
    /// How many local days to scan (1..=14).
    pub days: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct SlotOut {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// GET /api/v1/service/resources/{id}/slots — derived availability:
/// working windows − booked ranges − holidays, lead-time-clipped.
pub async fn get_slots(
    State(state): State<AppState>,
    Path(resource_id): Path<Uuid>,
    Query(query): Query<SlotsQuery>,
) -> Result<Json<ApiResponse<Vec<SlotOut>>>, CoreError> {
    require_service_ops(&state)?;
    let offset = query.tz_offset.unwrap_or(0);
    let days = query.days.unwrap_or(1).clamp(1, MAX_SLOT_DAYS);
    if !ops_service::schema::resource_active(state.pool(), resource_id)
        .await
        .map_err(CoreError::from)?
    {
        return Err(CoreError::NotFound("resource not found or inactive".into()));
    }

    let hours = ops_service::schema::get_resource_hours(state.pool(), resource_id)
        .await
        .map_err(CoreError::from)?;

    // Local-day span [first_midnight, last_midnight + 1d) in UTC.
    let span_start = local_midnight_utc(query.date, offset);
    let span_end = local_midnight_utc(query.date + chrono::Duration::days(days), offset);

    // Holidays are full local days of blockage.
    let mut occupied: Vec<Window> =
        ops_service::schema::booked_ranges(state.pool(), resource_id, span_start, span_end)
            .await
            .map_err(CoreError::from)?
            .into_iter()
            .map(|(s, e)| Window::new(s, e))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| CoreError::BadRequest(format!("{e:?}")))?;
    for holiday in ops_service::schema::resource_holidays(
        state.pool(),
        resource_id,
        query.date,
        query.date + chrono::Duration::days(days),
    )
    .await
    .map_err(CoreError::from)?
    {
        let window = Window::new(
            local_midnight_utc(holiday, offset),
            local_midnight_utc(holiday + chrono::Duration::days(1), offset),
        )
        .map_err(|e| CoreError::BadRequest(format!("{e:?}")))?;
        occupied.push(window);
    }

    let mut working = Vec::new();
    for day_offset in 0..days {
        working.extend(working_windows_for_day(
            query.date + chrono::Duration::days(day_offset),
            offset,
            &hours,
        ));
    }

    let earliest = Utc::now() + LEAD_TIME;
    let slots = schedule::bookable_windows(&working, &occupied, earliest, MIN_JOB_DURATION)
        .into_iter()
        .map(|w| SlotOut {
            start: w.start,
            end: w.end,
        })
        .collect();
    Ok(Json(ApiResponse::ok(slots)))
}

#[derive(Debug, Deserialize)]
pub struct BookRequest {
    pub resource_id: Uuid,
    /// Window start, RFC 3339.
    pub starts_at: DateTime<Utc>,
    /// Window end, RFC 3339.
    pub ends_at: DateTime<Utc>,
    /// Brand timezone offset, for the working-hours check.
    pub tz_offset: Option<i64>,
    /// Address or meeting link (e.g. a video-call URL).
    pub location: Option<String>,
}

/// POST /api/v1/service/quotes/{id}/book — customer acceptance + booking
/// in one step. A `sent` quote transitions to `accepted` here; the job
/// INSERT is the claim — the exclusion constraint rejects a lost race,
/// mapped to a friendly 409.
pub async fn book_quote(
    State(state): State<AppState>,
    Path(quote_id): Path<Uuid>,
    Json(body): Json<BookRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    require_service_ops(&state)?;
    let offset = body.tz_offset.unwrap_or(0);

    // 1. Quote must be sendable-to-accepted.
    let status = ops_service::schema::quote_status(state.pool(), quote_id)
        .await
        .map_err(CoreError::from)?
        .ok_or_else(|| CoreError::NotFound("quote not found".into()))?;
    if status == "sent" {
        let accepted = ops_service::schema::transition_quote(
            state.pool(),
            quote_id,
            ops_service::quote::QuoteStatus::Accepted,
        )
        .await
        .map_err(CoreError::from)?;
        if !accepted {
            return Err(CoreError::Conflict(
                "quote was just taken by someone else".into(),
            ));
        }
    } else if status != "accepted" {
        return Err(CoreError::Conflict(format!(
            "quote is {status}; only sent or accepted quotes can be booked"
        )));
    }

    // 2. Validate the proposed window against the resource's calendar.
    let proposed = Window::new(body.starts_at, body.ends_at)
        .map_err(|e| CoreError::BadRequest(format!("{e:?}")))?;
    if !ops_service::schema::resource_active(state.pool(), body.resource_id)
        .await
        .map_err(CoreError::from)?
    {
        return Err(CoreError::NotFound("resource not found or inactive".into()));
    }
    // Credential enforcement: every check type the brand requires must
    // be currently valid for the resource (see ESTATE_EXPANSION_DESIGN
    // — tutoring DBS, carpentry gas-safe, same mechanism).
    let required = &state.brand_config().service.required_checks;
    if !required.is_empty() {
        let valid =
            ops_service::schema::resource_valid_checks(state.pool(), body.resource_id, Utc::now())
                .await
                .map_err(CoreError::from)?;
        let missing: Vec<&String> = required.iter().filter(|r| !valid.contains(r)).collect();
        if !missing.is_empty() {
            let names: Vec<String> = missing.iter().map(|s| (*s).clone()).collect();
            return Err(CoreError::Forbidden(format!(
                "this resource is missing required credentials: {}",
                names.join(", ")
            )));
        }
    }
    let hours = ops_service::schema::get_resource_hours(state.pool(), body.resource_id)
        .await
        .map_err(CoreError::from)?;
    // Working windows for every local day the proposal touches.
    let first_day = (body.starts_at + chrono::Duration::hours(offset)).date_naive();
    let last_day = (body.ends_at + chrono::Duration::hours(offset)).date_naive();
    let mut working = Vec::new();
    let mut day = first_day;
    while day <= last_day {
        working.extend(working_windows_for_day(day, offset, &hours));
        day += chrono::Duration::days(1);
    }
    let occupied: Vec<Window> = ops_service::schema::booked_ranges(
        state.pool(),
        body.resource_id,
        body.starts_at,
        body.ends_at,
    )
    .await
    .map_err(CoreError::from)?
    .into_iter()
    .map(|(s, e)| Window::new(s, e))
    .collect::<Result<Vec<_>, _>>()
    .map_err(|e| CoreError::BadRequest(format!("{e:?}")))?;
    schedule::validate_booking(proposed, &working, &occupied, Utc::now(), MIN_JOB_DURATION)
        .map_err(|e| CoreError::BadRequest(format!("{e:?}")))?;

    // 3. The claim. Lost races surface as 23P01 → 409.
    let job_number = format!("JOB-{}", Uuid::now_v7().simple());
    let job_id = ops_service::schema::insert_scheduled_job(
        state.pool(),
        &ops_service::schema::NewScheduledJob {
            job_number: job_number.clone(),
            quote_id: Some(quote_id),
            user_id: None, // quote.user_id rides along at the invoice hand-off
            resource_id: body.resource_id,
            starts_at: body.starts_at,
            ends_at: body.ends_at,
            location: body.location,
        },
    )
    .await;
    if let Err(e) = &job_id
        && ops_service::schema::is_double_booking_error(e)
    {
        return Err(CoreError::Conflict(
            "that slot was just taken — please pick another time".into(),
        ));
    }
    let job_id = job_id.map_err(CoreError::from)?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "job_id": job_id, "job_number": job_number, "status": "scheduled",
    }))))
}
