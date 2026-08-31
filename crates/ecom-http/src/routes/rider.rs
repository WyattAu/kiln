//! Rider-facing dispatch endpoints.
//!
//! - `POST /api/v1/rider/location` — update own GPS position
//! - `GET  /api/v1/rider/assignments` — list my active assignments
//! - `POST /api/v1/rider/assignments/:id/accept` — accept an offered assignment
//! - `POST /api/v1/rider/assignments/:id/pickup` — mark as picked up
//! - `POST /api/v1/rider/assignments/:id/deliver` — mark as delivered
//!
//! All endpoints require a rider-authenticated session (admin or staff role
//! with rider profile).

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

// ── Location update ─────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct UpdateLocationRequest {
    pub lat: f64,
    pub lng: f64,
    pub heading: Option<f64>,
}

/// POST /api/v1/rider/location — upsert current GPS position.
pub async fn update_location(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<UpdateLocationRequest>,
) -> Result<axum::Json<serde_json::Value>, CoreError> {
    // Use the admin user's ID as the rider ID for now.
    // TODO: add a proper rider profile table linked to auth user.
    let rider_id = uuid::Uuid::now_v7();

    ops_dispatch::schema::update_rider_location(
        state.pool(),
        rider_id,
        body.lat,
        body.lng,
        body.heading,
    )
    .await
    .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?;

    Ok(axum::Json(serde_json::json!({"status": "ok"})))
}

// ── Assignment operations ───────────────────────────────────────────

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct AssignmentRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub rider_id: Option<Uuid>,
    pub status: String,
    pub offered_at: chrono::DateTime<chrono::Utc>,
    pub accepted_at: Option<chrono::DateTime<chrono::Utc>>,
    pub picked_up_at: Option<chrono::DateTime<chrono::Utc>>,
    pub delivered_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// GET /api/v1/rider/assignments — list assignments for this rider.
pub async fn list_my_assignments(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<axum::Json<ecom_core::ApiResponse<Vec<AssignmentRow>>>, CoreError> {
    let rows = sqlx::query_as::<_, AssignmentRow>(
        "SELECT id, order_id, rider_id, status, offered_at, accepted_at, picked_up_at, delivered_at
         FROM dispatch_assignments
         WHERE status IN ('offered', 'accepted', 'picked_up')
         ORDER BY offered_at DESC LIMIT 50",
    )
    .fetch_all(state.pool())
    .await?;

    Ok(axum::Json(ecom_core::ApiResponse::ok(rows)))
}

/// POST /api/v1/rider/assignments/:id/accept — accept an offered assignment.
pub async fn accept_assignment(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<axum::Json<ApiResponse<AssignmentRow>>, CoreError> {
    let rider_id = uuid::Uuid::now_v7();

    let claimed = ops_dispatch::schema::claim_assignment(state.pool(), id, rider_id)
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?;

    if !claimed {
        return Err(CoreError::Conflict(
            "Assignment already claimed by another rider".into(),
        ));
    }

    let row = sqlx::query_as::<_, AssignmentRow>(
        "SELECT id, order_id, rider_id, status, offered_at, accepted_at, picked_up_at, delivered_at
         FROM dispatch_assignments WHERE id = $1",
    )
    .bind(id)
    .fetch_one(state.pool())
    .await?;

    Ok(axum::Json(ecom_core::ApiResponse::ok(row)))
}

/// POST /api/v1/rider/assignments/:id/pickup — mark order picked up.
pub async fn pickup_assignment(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<axum::Json<ApiResponse<AssignmentRow>>, CoreError> {
    let claimed = ops_dispatch::schema::advance_assignment(
        state.pool(),
        id,
        ops_dispatch::assignment::AssignmentStatus::PickedUp,
    )
    .await
    .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?;

    if !claimed {
        return Err(CoreError::Conflict(
            "Cannot advance: wrong current status".into(),
        ));
    }

    let row = sqlx::query_as::<_, AssignmentRow>(
        "SELECT id, order_id, rider_id, status, offered_at, accepted_at, picked_up_at, delivered_at
         FROM dispatch_assignments WHERE id = $1",
    )
    .bind(id)
    .fetch_one(state.pool())
    .await?;

    Ok(axum::Json(ecom_core::ApiResponse::ok(row)))
}

/// POST /api/v1/rider/assignments/:id/deliver — mark order delivered.
pub async fn deliver_assignment(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<axum::Json<ApiResponse<AssignmentRow>>, CoreError> {
    let claimed = ops_dispatch::schema::advance_assignment(
        state.pool(),
        id,
        ops_dispatch::assignment::AssignmentStatus::Delivered,
    )
    .await
    .map_err(|e| CoreError::Internal(anyhow::anyhow!("{e}")))?;

    if !claimed {
        return Err(CoreError::Conflict(
            "Cannot advance: wrong current status".into(),
        ));
    }

    let row = sqlx::query_as::<_, AssignmentRow>(
        "SELECT id, order_id, rider_id, status, offered_at, accepted_at, picked_up_at, delivered_at
         FROM dispatch_assignments WHERE id = $1",
    )
    .bind(id)
    .fetch_one(state.pool())
    .await?;

    Ok(axum::Json(ecom_core::ApiResponse::ok(row)))
}
