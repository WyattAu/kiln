#![cfg(feature = "delivery")]

//! Courier delivery-run endpoints (marketplace locker fulfilment).
//!
//! A courier groups paid locker orders into a RUN: pickup stops (one per
//! restaurant) then dropoff stops (one per order, at a locker site). All
//! mutations are CAS transitions scoped to the owning rider.
//!
//! - `POST /api/v1/courier/runs` — create a run from order ids
//! - `GET  /api/v1/courier/runs` — my runs (`?active=true`)
//! - `GET  /api/v1/courier/runs/{id}` — manifest
//! - `POST /api/v1/courier/runs/{id}/start` — planned → collecting
//! - `POST /api/v1/courier/stops/{id}/collect` — pickup collected
//! - `POST /api/v1/courier/stops/{id}/drop` — generate access code, flip order
//! - `POST /api/v1/courier/runs/{id}/complete` — close the run

use axum::Json;
use axum::extract::{Path, Query, State};
use ecom_core::{ApiResponse, CoreError};
use rand::Rng;
use serde::Deserialize;
use uuid::Uuid;

use crate::middleware::auth::{AuthUser, RequireAdminOrManager};
use crate::routes::rider::rider_profile_id;
use crate::state::AppState;

use ecom_db::repositories::delivery_run_repo::{DeliveryRun, NewStop, RunStop};

#[derive(Debug, Deserialize)]
pub struct CreateRunRequest {
    pub order_ids: Vec<Uuid>,
    #[serde(default)]
    pub vehicle_note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RunsQuery {
    #[serde(default)]
    pub active: Option<bool>,
}

/// `POST /courier/runs` — create a run from paid locker orders.
///
/// Stops are auto-sequenced: one pickup per vendor (alphabetical by vendor
/// name), then dropoffs grouped per locker site.
type OrderRunRow = (Uuid, Option<Uuid>, String, Option<Uuid>, Option<String>);

#[allow(clippy::too_many_lines)]
pub async fn create_run(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<CreateRunRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let rider_id = rider_profile_id(&state, &auth).await?;
    if body.order_ids.is_empty() || body.order_ids.len() > 40 {
        return Err(CoreError::BadRequest("order_ids: 1-40 required".into()));
    }

    // Validate the batch in one pass: paid/processing, locker fulfilment,
    // destination set, not already on an active run.
    let rows: Vec<OrderRunRow> = sqlx::query_as(
        r"SELECT o.id, o.vendor_id, o.status::text, o.locker_site_id, active.run_id::text
             FROM orders o
             LEFT JOIN LATERAL (
                  SELECT s.run_id
                    FROM delivery_run_stops s
                   WHERE s.order_id = o.id AND s.kind = 'pickup'
                     AND s.status IN ('pending', 'collected')
                   LIMIT 1
             ) active ON true
            WHERE o.id = ANY($1)",
    )
    .bind(&body.order_ids)
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    if rows.len() != body.order_ids.len() {
        return Err(CoreError::BadRequest("one or more orders not found".into()));
    }
    let mut pickups: Vec<(Uuid, Uuid)> = Vec::new(); // (order_id, vendor_id)
    let mut dropoffs: Vec<(Uuid, Uuid)> = Vec::new(); // (order_id, locker_site_id)
    for (id, vendor_id, status, locker_site_id, active_run) in rows {
        if active_run.is_some() {
            return Err(CoreError::Conflict(format!(
                "order {id} is already on an active delivery run"
            )));
        }
        if !matches!(status.as_str(), "paid" | "processing") {
            return Err(CoreError::BadRequest(format!(
                "order {id} is {status} — only paid/processing orders can be run"
            )));
        }
        let Some(site) = locker_site_id else {
            return Err(CoreError::BadRequest(format!(
                "order {id} has no locker site (only locker orders are courier-runnable)"
            )));
        };
        let Some(vendor) = vendor_id else {
            return Err(CoreError::BadRequest(format!(
                "order {id} has no vendor — first-party orders use other fulfilment"
            )));
        };
        pickups.push((id, vendor));
        dropoffs.push((id, site));
    }

    // One pickup per vendor (fetch names for ordering), then dropoffs by site.
    pickups.sort_by_key(|(_, vid)| *vid);
    pickups.dedup_by_key(|(_, vid)| *vid);

    let mut stops: Vec<NewStop> = Vec::new();
    for (order_id, _vendor_id) in &pickups {
        stops.push(NewStop {
            kind: "pickup",
            order_id: Some(*order_id),
            locker_site_id: None,
        });
    }
    // Pickup stops must exist per vendor; the order_id on a pickup is just a
    // representative order (validation requires it be non-null).
    for (order_id, site) in &dropoffs {
        stops.push(NewStop {
            kind: "dropoff",
            order_id: Some(*order_id),
            locker_site_id: Some(*site),
        });
    }

    let (run, manifest) = state
        .delivery_run_repo()
        .create_run(rider_id, body.vehicle_note.as_deref(), &stops)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    tracing::info!(run_id = %run.id, rider = %rider_id, orders = dropoffs.len(), "delivery run created");
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "run": run,
        "stops": manifest,
    }))))
}

/// `GET /courier/runs` — the caller's runs.
pub async fn list_runs(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<RunsQuery>,
) -> Result<Json<ApiResponse<Vec<DeliveryRun>>>, CoreError> {
    let rider_id = rider_profile_id(&state, &auth).await?;
    let runs = state
        .delivery_run_repo()
        .runs_for_rider(rider_id, q.active.unwrap_or(false))
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(runs)))
}

async fn owned_run(
    state: &AppState,
    auth: &AuthUser,
    run_id: Uuid,
) -> Result<(Uuid, DeliveryRun), CoreError> {
    let rider_id = rider_profile_id(state, auth).await?;
    let run = state
        .delivery_run_repo()
        .get_run(run_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Run not found".into()))?;
    if run.rider_profile_id != rider_id && !auth.role.is_admin_or_manager() {
        return Err(CoreError::Forbidden("Not your run".into()));
    }
    Ok((rider_id, run))
}

/// `GET /courier/runs/{id}` — manifest.
pub async fn get_run(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let (_, run) = owned_run(&state, &auth, id).await?;
    let stops = state
        .delivery_run_repo()
        .run_stops(run.id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "run": run,
        "stops": stops,
    }))))
}

/// `POST /courier/runs/{id}/start` — planned → collecting.
pub async fn start_run(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<DeliveryRun>>, CoreError> {
    let (rider_id, _) = owned_run(&state, &auth, id).await?;
    let ok = state
        .delivery_run_repo()
        .start_run(id, rider_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !ok {
        return Err(CoreError::Conflict("Run is not in 'planned' state".into()));
    }
    let run = state
        .delivery_run_repo()
        .get_run(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Run not found".into()))?;
    Ok(Json(ApiResponse::ok(run)))
}

/// `POST /courier/stops/{id}/collect` — pickup stop CAS collect.
pub async fn collect_stop(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<RunStop>>, CoreError> {
    let rider_id = rider_profile_id(&state, &auth).await?;
    let repo = state.delivery_run_repo().clone();
    let stop = repo
        .get_stop(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Stop not found".into()))?;

    let ok = repo
        .collect_pickup(id, rider_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !ok {
        return Err(CoreError::Conflict(
            "Cannot collect: not a pending pickup on your collecting run".into(),
        ));
    }
    if let Some(run_id) = Some(stop.run_id) {
        repo.maybe_advance_to_in_transit(run_id)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    }
    let stop = repo
        .get_stop(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Stop not found".into()))?;
    Ok(Json(ApiResponse::ok(stop)))
}

/// `POST /courier/stops/{id}/drop` — dropoff stop CAS drop.
///
/// Generates a 6-digit pickup access code (hashed at rest), flips the order
/// to `ready_for_collection`, emits `order.locker_ready`, and emails the
/// code to the buyer.
/// Optional body for `POST /courier/stops/{id}/drop`.
#[derive(Debug, Deserialize)]
pub struct DropStopBody {
    /// Physical compartment the order was placed in ("A3", "12", …).
    /// Shown on the buyer's receiving screen; None = unassigned.
    #[serde(default)]
    pub door_label: Option<String>,
}

pub async fn drop_stop(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    body: Option<Json<DropStopBody>>,
) -> Result<Json<ApiResponse<RunStop>>, CoreError> {
    let rider_id = rider_profile_id(&state, &auth).await?;
    let door_label = body
        .as_ref()
        .and_then(|Json(b)| b.door_label.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let repo = state.delivery_run_repo().clone();
    let stop = repo
        .get_stop(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Stop not found".into()))?;

    // 6-digit code — `hash_pickup_code` HMACs with `MFA_SECRET` (salted
    // against DB-dump brute force on the 10^6 code space).
    let code: u32 = rand::rng().random_range(0..1_000_000);
    let code_str = format!("{code:06}");
    let code_hash = ecom_auth::hash_pickup_code(&code_str);
    let expires = chrono::Utc::now() + chrono::Duration::hours(24);

    let (dropped, order_id) = repo
        .drop_order(id, rider_id, &code_hash, expires, door_label)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !dropped {
        return Err(CoreError::Conflict(
            "Cannot drop: not a pending dropoff on your run".into(),
        ));
    }

    // Email the code (non-fatal — the order page also shows it).
    if order_id.is_some() {
        let context = email_context(repo.as_ref(), id).await;
        send_locker_ready_email(&state, order_id, context.as_ref(), &code_str, door_label).await;
        repo.maybe_advance_to_in_transit(stop.run_id)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    }

    // Best-effort status push for the drop (parallel to the email).
    if let Some(oid) = order_id {
        let pool = state.pool().clone();
        let base = state.config().public_base_url.clone();
        tokio::spawn(crate::services::status_push::queue_status_push(
            pool,
            base,
            oid,
            "ready_for_collection".to_string(),
        ));
    }

    let stop = repo
        .get_stop(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Stop not found".into()))?;
    Ok(Json(ApiResponse::ok(stop)))
}

/// `POST /courier/runs/{id}/complete` — close the run.
pub async fn complete_run(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<DeliveryRun>>, CoreError> {
    let (rider_id, _) = owned_run(&state, &auth, id).await?;
    let ok = state
        .delivery_run_repo()
        .complete_run(id, rider_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !ok {
        return Err(CoreError::Conflict(
            "Cannot complete: run not active or stops still pending".into(),
        ));
    }
    let run = state
        .delivery_run_repo()
        .get_run(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Run not found".into()))?;
    Ok(Json(ApiResponse::ok(run)))
}

// ── Admin monitor ───────────────────────────────────────────────────

/// `GET /admin/courier/runs` — all non-terminal runs with stop counts.
pub async fn admin_active_runs(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let runs = state
        .delivery_run_repo()
        .active_runs()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let mut out = Vec::with_capacity(runs.len());
    for run in &runs {
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT COUNT(*) FILTER (WHERE kind = 'pickup'),
                    COUNT(*) FILTER (WHERE kind = 'dropoff' AND status = 'dropped'),
                    COUNT(*) FILTER (WHERE kind = 'dropoff' AND status = 'pending')
               FROM delivery_run_stops WHERE run_id = $1",
        )
        .bind(run.id)
        .fetch_one(state.pool())
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
        out.push(serde_json::json!({
            "run": run,
            "pickups": counts.0,
            "dropped": counts.1,
            "pending_dropoffs": counts.2,
        }));
    }
    Ok(Json(ApiResponse::ok(serde_json::Value::Array(out))))
}

/// `GET /admin/locker-sites` (public variant is unauthenticated and returns
/// active sites only) — admin listing includes all statuses.
pub async fn admin_locker_sites(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<ecom_db::repositories::delivery_run_repo::LockerSite>>>, CoreError>
{
    let sites = sqlx::query_as::<_, ecom_db::repositories::delivery_run_repo::LockerSite>(
        "SELECT id, name, slug, address, lat, lng, hours, instructions, status
         FROM locker_sites ORDER BY name ASC",
    )
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(sites)))
}

/// `POST /admin/locker-sites` — create a locker site.
#[derive(Debug, Deserialize)]
pub struct CreateLockerSite {
    pub name: String,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub address: Option<serde_json::Value>,
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lng: Option<f64>,
    #[serde(default)]
    pub hours: Option<serde_json::Value>,
    #[serde(default)]
    pub instructions: Option<String>,
}

pub async fn admin_create_locker_site(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateLockerSite>,
) -> Result<Json<ApiResponse<ecom_db::repositories::delivery_run_repo::LockerSite>>, CoreError> {
    if body.name.trim().is_empty() {
        return Err(CoreError::BadRequest("name is required".into()));
    }
    let slug = body.slug.clone().unwrap_or_else(|| {
        let mut s: String = body
            .name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        while s.contains("--") {
            s = s.replace("--", "-");
        }
        s.trim_matches('-').to_string()
    });
    let site = sqlx::query_as::<_, ecom_db::repositories::delivery_run_repo::LockerSite>(
        "INSERT INTO locker_sites (id, name, slug, address, lat, lng, hours, instructions)
         VALUES ($1, $2, $3, COALESCE($4, '{}'::jsonb), $5, $6, COALESCE($7, '{}'::jsonb), $8)
         RETURNING id, name, slug, address, lat, lng, hours, instructions, status",
    )
    .bind(Uuid::now_v7())
    .bind(body.name.trim())
    .bind(slug)
    .bind(body.address)
    .bind(body.lat)
    .bind(body.lng)
    .bind(body.hours)
    .bind(body.instructions)
    .fetch_one(state.pool())
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            CoreError::Conflict("Locker site slug already exists".into())
        }
        _ => CoreError::Internal(e.into()),
    })?;
    Ok(Json(ApiResponse::ok(site)))
}

/// `GET /api/v1/locker-sites` — public directory of active sites for the
/// checkout dropdown.
pub async fn public_locker_sites(
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<ecom_db::repositories::delivery_run_repo::LockerSite>>>, CoreError>
{
    let sites = state
        .delivery_run_repo()
        .active_locker_sites()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(sites)))
}

/// `GET /api/v1/courier/available` — paid locker orders with no active run.
/// Rider-gated view for the "start a run" picker.
type AvailableOrderRow = (
    Uuid,
    String,
    String,
    Option<String>,
    Option<String>,
    rust_decimal::Decimal,
    Option<String>,
);

pub async fn available_orders(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let _rider_id = rider_profile_id(&state, &auth).await?;
    let rows: Vec<AvailableOrderRow> = sqlx::query_as(
        r"SELECT o.id, o.order_number, o.first_name, LEFT(o.last_name, 1), o.status::text,
                     o.total, v.name
                FROM orders o
                LEFT JOIN vendors v ON v.id = o.vendor_id
                LEFT JOIN LATERAL (
                     SELECT s.run_id FROM delivery_run_stops s
                      WHERE s.order_id = o.id AND s.kind = 'pickup'
                        AND s.status IN ('pending', 'collected') LIMIT 1
                ) active ON true
               WHERE o.fulfilment_method = 'locker'
                 AND o.status IN ('paid', 'processing')
                 AND o.locker_site_id IS NOT NULL
                 AND active.run_id IS NULL
               ORDER BY o.created_at ASC
               LIMIT 100",
    )
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    let out: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(id, num, first, last_initial, status, total, vendor)| {
            serde_json::json!({
                "id": id, "order_number": num, "buyer": format!("{first} {}.", last_initial.unwrap_or_default()),
                "status": status, "total": total, "vendor": vendor,
            })
        })
        .collect();
    Ok(Json(ApiResponse::ok(serde_json::Value::Array(out))))
}

/// Fetch the locker-ready email context for a stop (email, order
/// number, site name, address, instructions).
async fn email_context(
    repo: &dyn crate::ports::DeliveryRunPort,
    stop_id: Uuid,
) -> Option<(String, String, String, serde_json::Value, String)> {
    repo.stop_email_context(stop_id).await.unwrap_or(None)
}

/// Build and send the locker-ready email: pickup code, door label,
/// per-item allergen restatement (FSMS/legal gate), site instructions.
/// Every failure inside is non-fatal — the order page also shows the
/// code, and the drop itself has already been committed.
async fn send_locker_ready_email(
    state: &AppState,
    order_id: Option<Uuid>,
    context: Option<&(String, String, String, serde_json::Value, String)>,
    code_str: &str,
    door_label: Option<&str>,
) {
    let Some(order_id) = order_id else {
        return;
    };
    let Some((email, order_number, site_name, _addr, instructions)) = context else {
        return;
    };
    let Some(sender) = state.email_sender() else {
        return;
    };
    let door_html = door_label.map_or_else(String::new, |d| {
        format!("<p>Collect from locker <strong style=\"font-size:1.3em\">{d}</strong>.</p>")
    });
    // Allergen restatement per item: joined from the live variant rows
    // (the order_items snapshot predates the disclosure column).
    let order_items = state
        .order_repo()
        .get_items(order_id)
        .await
        .unwrap_or_default();
    let variant_ids: Vec<Uuid> = order_items.iter().map(|i| i.product_variant_id).collect();
    let allergen_map: std::collections::HashMap<Uuid, Vec<String>> =
        sqlx::query_as::<_, (Uuid, Option<Vec<String>>)>(
            "SELECT id, allergens FROM product_variants WHERE id = ANY($1)",
        )
        .bind(&variant_ids)
        .fetch_all(state.pool())
        .await
        .map(|rows| {
            rows.into_iter()
                .filter_map(|(id, a)| a.map(|a| (id, a)))
                .collect()
        })
        .unwrap_or_default();
    let items_html = order_items
        .iter()
        .filter_map(|i| {
            allergen_map
                .get(&i.product_variant_id)
                .filter(|a| !a.is_empty())
                .map(|a| {
                    format!(
                        "<li>{} ({}): {}</li>",
                        i.product_name,
                        i.variant_name,
                        a.join(", ")
                    )
                })
        })
        .collect::<Vec<_>>();
    let allergens_html = if items_html.is_empty() {
        String::new()
    } else {
        format!(
            "<p style=\"font-size:12px;color:#6b5d52\">Allergens in this order:<ul>{}</ul></p>",
            items_html.join("")
        )
    };
    let instructions_html = if instructions.is_empty() {
        String::new()
    } else {
        format!("<p><em>{instructions}</em></p>")
    };
    let html = format!(
        "<html><body><h2>Your order is ready for pickup</h2>\
         <p>Order <strong>{order_number}</strong> is now available at:</p>\
         <p><strong>{site_name}</strong></p>\
         {door_html}\
         <p>Your pickup code: <strong style=\"font-size:1.6em;letter-spacing:0.2em\">{code_str}</strong></p>\
         <p>Show this code to collect. It expires in 24 hours.</p>\
         {allergens_html}\
         {instructions_html}</body></html>"
    );
    if let Err(e) = sender
        .send(
            email,
            &format!("Pickup code for order {order_number}"),
            &html,
        )
        .await
    {
        tracing::warn!(error = %e, "locker-ready email failed (non-fatal)");
    }
}

/// `POST /admin/runs/{id}/optimize` — reorder the run's pending stops
/// by distance (nearest-neighbour + 2-opt, Wave F8). Coordinates come
/// from each stop's locker site / vendor pin; stops without a usable
/// pin keep their relative order at the tail.
#[derive(Debug, serde::Deserialize)]
pub struct OptimizeRun {
    /// Optional rider convenience: seed the route from these ids.
    #[serde(default)]
    pub keep_order: bool,
}

pub async fn optimize_run(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    use crate::services::route_optimizer::{RouteStop, optimize};

    let repo = state.delivery_run_repo();
    let stops = repo
        .run_stops(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    // Only pending DROPOFF stops are movable (pickups happen first, at
    // the vendor; done stops keep their place).
    let pending: Vec<_> = stops
        .iter()
        .filter(|s| s.status == "pending" && s.kind == "dropoff")
        .collect();

    // Resolve a pin for each pending stop: locker site first, else the
    // order's vendor.
    let mut pinned: Vec<(Uuid, RouteStop)> = Vec::new();
    let mut unpinned: Vec<Uuid> = Vec::new();
    for stop in &pending {
        let pin: Option<(Option<f64>, Option<f64>)> = if let Some(site) = stop.locker_site_id {
            sqlx::query_as::<_, (Option<f64>, Option<f64>)>(
                "SELECT lat, lng FROM locker_sites WHERE id = $1",
            )
            .bind(site)
            .fetch_optional(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?
            .filter(|(la, lo)| la.is_some() && lo.is_some())
        } else if let Some(order_id) = stop.order_id {
            sqlx::query_as::<_, (Option<f64>, Option<f64>)>(
                "SELECT v.lat, v.lng FROM orders o JOIN vendors v ON v.id = o.vendor_id
                  WHERE o.id = $1",
            )
            .bind(order_id)
            .fetch_optional(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?
            .filter(|(la, lo)| la.is_some() && lo.is_some())
        } else {
            None
        };
        match pin {
            Some((Some(lat), Some(lng))) => pinned.push((
                stop.id,
                RouteStop {
                    index: pinned.len(),
                    lat,
                    lng,
                },
            )),
            _ => unpinned.push(stop.id),
        }
    }

    // Optimized pinned order; un-pinned stops append in original order.
    let mut ordered: Vec<Uuid> = if pinned.len() > 1 {
        let pts: Vec<RouteStop> = pinned.iter().map(|(_, p)| *p).collect();
        optimize(&pts).into_iter().map(|i| pinned[i].0).collect()
    } else {
        pinned.iter().map(|(id, _)| *id).collect()
    };
    ordered.extend(unpinned);

    let updated = repo
        .reorder_pending_stops(id, &ordered)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Protocol(msg) => CoreError::BadRequest(msg.clone()),
            _ => CoreError::Internal(e.into()),
        })?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "optimized": ordered.len(),
        "stops": updated,
    }))))
}
