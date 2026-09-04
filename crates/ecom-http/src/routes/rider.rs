//! Rider-facing dispatch endpoints.
//!
//! - `GET  /api/v1/rider/me` — own profile (drives the courier app's
//!   pending/approved gate)
//! - `POST /api/v1/rider/location` — update own GPS position
//! - `GET  /api/v1/rider/assignments` — list MY active assignments
//! - `POST /api/v1/rider/assignments/:id/accept` — accept an offered assignment
//! - `POST /api/v1/rider/assignments/:id/pickup` — mark as picked up
//! - `POST /api/v1/rider/assignments/:id/deliver` — mark as delivered
//!
//! Authorization: `rider` role with an `approved` profile, or admin/manager
//! (support/debug). The rider id is the `rider_profiles` row — never a minted
//! UUID (the old behavior wrote orphan rows and leaked everyone's
//! assignments).

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::AuthUser;
use crate::state::AppState;

/// Resolve the caller's rider identity: `Ok(profile_id)` when the user is an
/// approved rider (or staff acting on their own profile); staff get their own
/// profile if one exists.
pub async fn rider_profile_id(state: &AppState, auth: &AuthUser) -> Result<Uuid, CoreError> {
    let Ok(uid) = auth.user_id.parse::<Uuid>() else {
        return Err(CoreError::Unauthorized);
    };
    let profile = ecom_db::repositories::rider_repo::RiderProfileRepo::new(state.pool().clone())
        .get_by_user_id(uid)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("No rider profile — register first".into()))?;

    let is_staff = auth.role.is_admin_or_manager();
    if !is_staff {
        if auth.role != ecom_core::enums::UserRole::Rider {
            return Err(CoreError::Forbidden("Rider role required".into()));
        }
        if profile.status != ecom_db::repositories::rider_repo::rider_status::APPROVED {
            return Err(CoreError::Forbidden(format!(
                "Rider profile is '{}' — awaiting approval",
                profile.status
            )));
        }
    }
    Ok(profile.id)
}

// ── Profile ─────────────────────────────────────────────────────────

/// GET /api/v1/rider/me — the caller's rider profile.
pub async fn me(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<axum::Json<ApiResponse<ecom_db::repositories::rider_repo::RiderProfile>>, CoreError> {
    let Ok(uid) = auth.user_id.parse::<Uuid>() else {
        return Err(CoreError::Unauthorized);
    };
    let profile = ecom_db::repositories::rider_repo::RiderProfileRepo::new(state.pool().clone())
        .get_by_user_id(uid)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("No rider profile".into()))?;
    Ok(axum::Json(ApiResponse::ok(profile)))
}

// ── Location update ─────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct UpdateLocationRequest {
    pub lat: f64,
    pub lng: f64,
    pub heading: Option<f64>,
}

/// POST /api/v1/rider/location — upsert current GPS position.
pub async fn update_location(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<UpdateLocationRequest>,
) -> Result<axum::Json<serde_json::Value>, CoreError> {
    let rider_id = rider_profile_id(&state, &auth).await?;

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

/// GET /api/v1/rider/assignments — assignments for THIS rider only.
pub async fn list_my_assignments(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<axum::Json<ApiResponse<Vec<AssignmentRow>>>, CoreError> {
    let rider_id = rider_profile_id(&state, &auth).await?;
    let rows = sqlx::query_as::<_, AssignmentRow>(
        "SELECT id, order_id, rider_id, status, offered_at, accepted_at, picked_up_at, delivered_at
         FROM dispatch_assignments
         WHERE rider_id = $1 AND status IN ('offered', 'accepted', 'picked_up')
         ORDER BY offered_at DESC LIMIT 50",
    )
    .bind(rider_id)
    .fetch_all(state.pool())
    .await?;

    Ok(axum::Json(ApiResponse::ok(rows)))
}

/// POST /api/v1/rider/assignments/:id/accept — accept an offered assignment.
pub async fn accept_assignment(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<axum::Json<ApiResponse<AssignmentRow>>, CoreError> {
    let rider_id = rider_profile_id(&state, &auth).await?;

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

    Ok(axum::Json(ApiResponse::ok(row)))
}

/// POST /api/v1/rider/assignments/:id/pickup — mark order picked up.
pub async fn pickup_assignment(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<axum::Json<ApiResponse<AssignmentRow>>, CoreError> {
    let rider_id = rider_profile_id(&state, &auth).await?;
    assert_own_assignment(state.pool(), id, rider_id).await?;
    advance(
        state,
        id,
        ops_dispatch::assignment::AssignmentStatus::PickedUp,
    )
    .await
}

/// POST /api/v1/rider/assignments/:id/deliver — mark order delivered.
pub async fn deliver_assignment(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<axum::Json<ApiResponse<AssignmentRow>>, CoreError> {
    let rider_id = rider_profile_id(&state, &auth).await?;
    assert_own_assignment(state.pool(), id, rider_id).await?;
    advance(
        state,
        id,
        ops_dispatch::assignment::AssignmentStatus::Delivered,
    )
    .await
}

/// Verify the assignment is claimed by this rider before a CAS advance.
async fn assert_own_assignment(
    pool: &sqlx::PgPool,
    id: Uuid,
    rider_id: Uuid,
) -> Result<(), CoreError> {
    let owner: Option<(Option<Uuid>,)> =
        sqlx::query_as("SELECT rider_id FROM dispatch_assignments WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    match owner {
        Some((Some(rid),)) if rid == rider_id => Ok(()),
        _ => Err(CoreError::Forbidden("Not your assignment".into())),
    }
}

async fn advance(
    state: AppState,
    id: Uuid,
    to: ops_dispatch::assignment::AssignmentStatus,
) -> Result<axum::Json<ApiResponse<AssignmentRow>>, CoreError> {
    let claimed = ops_dispatch::schema::advance_assignment(state.pool(), id, to)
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

    Ok(axum::Json(ApiResponse::ok(row)))
}
