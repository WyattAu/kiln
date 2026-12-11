#![cfg(feature = "delivery")]

//! Dispatch routes — admin zone management, assignment operations.
//!
//! - `GET  /api/v1/admin/dispatch/zones` — list delivery zones
//! - `POST /api/v1/admin/dispatch/zones` — create a zone (`PostGIS` polygon)
//! - `DELETE /api/v1/admin/dispatch/zones/:id` — remove a zone
//! - `GET  /api/v1/admin/dispatch/assignments` — list assignments with filters
//! - `GET  /api/v1/admin/dispatch/assignments/:id` — single assignment detail
//! - `PATCH /api/v1/admin/dispatch/assignments/:id` — advance status (CAS)
//!
//! All endpoints require admin authentication.
//! Zone creation requires a valid `GeoJSON` Polygon and a name.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

// ── Rider Profile endpoints ────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreateRiderRequest {
    pub name: String,
    pub phone: Option<String>,
    pub vehicle_type: Option<String>,
    pub zone_id: Option<Uuid>,
}

/// POST /api/v1/admin/dispatch/riders — create or update a rider profile.
pub async fn create_rider(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateRiderRequest>,
) -> Result<(StatusCode, Json<ApiResponse<RiderProfileResponse>>), CoreError> {
    // Use a test user ID for now; in production, link to auth user.
    let user_id = uuid::Uuid::now_v7();
    let profile = state
        .rider_profile_repo()
        .upsert(
            user_id,
            &body.name,
            body.phone.as_deref(),
            body.vehicle_type.as_deref(),
            body.zone_id,
        )
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?;

    tracing::info!(rider_id = %profile.id, name = %profile.name, "rider profile created");

    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::ok(RiderProfileResponse {
            id: profile.id,
            user_id: profile.user_id,
            name: profile.name,
            phone: profile.phone,
            vehicle_type: profile.vehicle_type,
            is_active: profile.is_active,
            zone_id: profile.zone_id,
        })),
    ))
}

#[derive(Debug, Serialize)]
pub struct RiderProfileResponse {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub phone: Option<String>,
    pub vehicle_type: Option<String>,
    pub is_active: bool,
    pub zone_id: Option<Uuid>,
}

/// GET /api/v1/admin/dispatch/riders — list all rider profiles.
pub async fn list_riders(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<RiderProfileResponse>>>, CoreError> {
    let profiles = state
        .rider_profile_repo()
        .list()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?;

    let response: Vec<RiderProfileResponse> = profiles
        .into_iter()
        .map(|p| RiderProfileResponse {
            id: p.id,
            user_id: p.user_id,
            name: p.name,
            phone: p.phone,
            vehicle_type: p.vehicle_type,
            is_active: p.is_active,
            zone_id: p.zone_id,
        })
        .collect();

    Ok(Json(ApiResponse::ok(response)))
}

/// GET /api/v1/admin/dispatch/riders/:id — get rider profile by ID.
pub async fn get_rider(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<RiderProfileResponse>>, CoreError> {
    let profile = state
        .rider_profile_repo()
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?
        .ok_or_else(|| CoreError::NotFound("Rider not found".into()))?;

    Ok(Json(ApiResponse::ok(RiderProfileResponse {
        id: profile.id,
        user_id: profile.user_id,
        name: profile.name,
        phone: profile.phone,
        vehicle_type: profile.vehicle_type,
        is_active: profile.is_active,
        zone_id: profile.zone_id,
    })))
}

/// PATCH /api/v1/admin/dispatch/riders/:id — toggle active status.
pub async fn toggle_rider_active(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<serde_json::Value>,
) -> Result<StatusCode, CoreError> {
    let active = body
        .get("is_active")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| CoreError::BadRequest("is_active boolean required".into()))?;

    let rows = state
        .rider_profile_repo()
        .set_active(id, active)
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?;

    if rows == 0 {
        return Err(CoreError::NotFound("Rider not found".into()));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// PATCH /api/v1/admin/dispatch/riders/:id/status — approve/suspend/pending.
///
/// Only `approved` riders can claim delivery work; self-registered riders
/// start as `pending` and must be approved here.
pub async fn set_rider_status(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<serde_json::Value>,
) -> Result<StatusCode, CoreError> {
    use ecom_db::repositories::rider_repo::rider_status;
    let status = body
        .get("status")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| CoreError::BadRequest("status string required".into()))?;
    if !matches!(
        status,
        rider_status::PENDING | rider_status::APPROVED | rider_status::SUSPENDED
    ) {
        return Err(CoreError::BadRequest(
            "status must be pending | approved | suspended".into(),
        ));
    }

    let rows = state
        .rider_profile_repo()
        .set_status(id, status)
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?;

    if rows == 0 {
        return Err(CoreError::NotFound("Rider not found".into()));
    }
    tracing::info!(rider_id = %id, status, "rider lifecycle status set");
    Ok(StatusCode::NO_CONTENT)
}

// ── Zone endpoints ──────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreateZoneRequest {
    pub name: String,
    /// `GeoJSON` Polygon coordinates: `[[lng, lat], ...]` ring.
    pub polygon: Vec<[f64; 2]>,
}

#[derive(Debug, Serialize)]
pub struct ZoneResponse {
    pub id: Uuid,
    pub name: String,
}

/// POST /api/v1/admin/dispatch/zones — create a delivery zone.
pub async fn create_zone(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateZoneRequest>,
) -> Result<(StatusCode, Json<ApiResponse<ZoneResponse>>), CoreError> {
    if body.name.is_empty() {
        return Err(CoreError::BadRequest("Zone name required".into()));
    }
    if body.polygon.len() < 3 {
        return Err(CoreError::BadRequest(
            "Polygon must have at least 3 vertices".into(),
        ));
    }
    #[allow(clippy::float_cmp)]
    if body.polygon[0] != body.polygon[body.polygon.len() - 1] {
        return Err(CoreError::BadRequest(
            "Polygon ring must be closed (first == last vertex)".into(),
        ));
    }

    let id = Uuid::now_v7();
    let coords: Vec<String> = body
        .polygon
        .iter()
        .map(|c| format!("{} {}", c[0], c[1]))
        .collect();
    let wkt = format!("SRID=4326;POLYGON(({}))", coords.join(", "));

    sqlx::query(
        "INSERT INTO dispatch_zones (id, name, area)
         VALUES ($1, $2, ST_GeogFromText($3))",
    )
    .bind(id)
    .bind(&body.name)
    .bind(&wkt)
    .execute(state.pool())
    .await?;

    tracing::info!(zone_id = %id, name = %body.name, "delivery zone created");

    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::ok(ZoneResponse {
            id,
            name: body.name,
        })),
    ))
}

/// GET /api/v1/admin/dispatch/zones — list delivery zones.
pub async fn list_zones(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<ZoneRow>>>, CoreError> {
    let zones = sqlx::query_as::<_, ZoneRow>(
        "SELECT id, name, created_at FROM dispatch_zones ORDER BY name",
    )
    .fetch_all(state.pool())
    .await?;
    Ok(Json(ApiResponse::ok(zones)))
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct ZoneRow {
    pub id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
}

/// DELETE /api/v1/admin/dispatch/zones/:id — remove a delivery zone.
pub async fn delete_zone(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, CoreError> {
    let rows = sqlx::query("DELETE FROM dispatch_zones WHERE id = $1")
        .bind(id)
        .execute(state.pool())
        .await?
        .rows_affected();

    if rows == 0 {
        return Err(CoreError::NotFound("Zone not found".into()));
    }
    Ok(StatusCode::NO_CONTENT)
}

// ── Assignment endpoints ────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct ListAssignmentsParams {
    pub status: Option<String>,
    #[serde(default = "default_page")]
    pub page: u32,
    #[serde(default = "default_per_page")]
    pub per_page: u32,
}

const fn default_page() -> u32 {
    1
}
const fn default_per_page() -> u32 {
    20
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct AssignmentRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub rider_id: Option<Uuid>,
    pub status: String,
    pub offered_at: DateTime<Utc>,
    pub accepted_at: Option<DateTime<Utc>>,
    pub picked_up_at: Option<DateTime<Utc>>,
    pub delivered_at: Option<DateTime<Utc>>,
}

/// GET /api/v1/admin/dispatch/assignments — list with optional status filter.
pub async fn list_assignments(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ListAssignmentsParams>,
) -> Result<Json<ApiResponse<Vec<AssignmentRow>>>, CoreError> {
    let limit = i64::from(params.per_page.min(100));
    let offset = i64::from(params.page.max(1) - 1) * limit;

    let rows = if let Some(status) = &params.status {
        sqlx::query_as::<_, AssignmentRow>(
            "SELECT id, order_id, rider_id, status, offered_at, accepted_at, picked_up_at, delivered_at
             FROM dispatch_assignments WHERE status = $1 ORDER BY offered_at DESC LIMIT $2 OFFSET $3",
        )
        .bind(status)
        .bind(limit)
        .bind(offset)
        .fetch_all(state.pool())
        .await?
    } else {
        sqlx::query_as::<_, AssignmentRow>(
            "SELECT id, order_id, rider_id, status, offered_at, accepted_at, picked_up_at, delivered_at
             FROM dispatch_assignments ORDER BY offered_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(state.pool())
        .await?
    };

    Ok(Json(ApiResponse::ok(rows)))
}

/// GET /api/v1/admin/dispatch/assignments/:id — single assignment detail.
pub async fn get_assignment(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<AssignmentRow>>, CoreError> {
    let row = sqlx::query_as::<_, AssignmentRow>(
        "SELECT id, order_id, rider_id, status, offered_at, accepted_at, picked_up_at, delivered_at
         FROM dispatch_assignments WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await?
    .ok_or_else(|| CoreError::NotFound("Assignment not found".into()))?;

    Ok(Json(ApiResponse::ok(row)))
}

/// PATCH /api/v1/admin/dispatch/assignments/:id — advance status (CAS).
#[derive(Debug, Deserialize)]
pub struct AdvanceAssignmentRequest {
    /// Target status: "accepted", "`picked_up`", "delivered", "cancelled", "failed".
    pub status: String,
    /// Rider ID required when advancing to "accepted".
    pub rider_id: Option<Uuid>,
}

pub async fn advance_assignment(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<AdvanceAssignmentRequest>,
) -> Result<Json<ApiResponse<AssignmentRow>>, CoreError> {
    let _new_status = match body.status.as_str() {
        "accepted" => {
            let rider = body
                .rider_id
                .ok_or_else(|| CoreError::BadRequest("rider_id required for accepted".into()))?;
            ops_dispatch::schema::claim_assignment(state.pool(), id, rider)
                .await
                .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?;
            "accepted"
        }
        "picked_up" => ops_dispatch::schema::advance_assignment(
            state.pool(),
            id,
            ops_dispatch::assignment::AssignmentStatus::PickedUp,
        )
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?
        .then_some("picked_up")
        .ok_or_else(|| CoreError::BadRequest("Cannot advance: wrong current status".into()))?,
        "delivered" => ops_dispatch::schema::advance_assignment(
            state.pool(),
            id,
            ops_dispatch::assignment::AssignmentStatus::Delivered,
        )
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?
        .then_some("delivered")
        .ok_or_else(|| CoreError::BadRequest("Cannot advance: wrong current status".into()))?,
        "cancelled" => ops_dispatch::schema::advance_assignment(
            state.pool(),
            id,
            ops_dispatch::assignment::AssignmentStatus::Cancelled,
        )
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?
        .then_some("cancelled")
        .ok_or_else(|| CoreError::BadRequest("Cannot advance: wrong current status".into()))?,
        "failed" => ops_dispatch::schema::advance_assignment(
            state.pool(),
            id,
            ops_dispatch::assignment::AssignmentStatus::Failed,
        )
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?
        .then_some("failed")
        .ok_or_else(|| CoreError::BadRequest("Cannot advance: wrong current status".into()))?,
        _ => {
            return Err(CoreError::BadRequest(format!(
                "Invalid status: {}",
                body.status
            )));
        }
    };

    let row = sqlx::query_as::<_, AssignmentRow>(
        "SELECT id, order_id, rider_id, status, offered_at, accepted_at, picked_up_at, delivered_at
         FROM dispatch_assignments WHERE id = $1",
    )
    .bind(id)
    .fetch_one(state.pool())
    .await?;

    // Delivered assignment closes the order (Wave M2): the dispatch
    // lifecycle owns the final transition for rider-delivered orders.
    if body.status == "delivered"
        && let Err(e) = sqlx::query(
            "UPDATE orders SET status = 'delivered', updated_at = now()
              WHERE id = $1 AND status = 'ready_for_collection'",
        )
        .bind(row.order_id)
        .execute(state.pool())
        .await
    {
        tracing::error!(error = %e, order_id = %row.order_id, "delivered assignment: order close failed");
    }

    tracing::info!(
        assignment_id = %id,
        order_id = %row.order_id,
        status = %row.status,
        "dispatch assignment advanced"
    );

    Ok(Json(ApiResponse::ok(row)))
}
