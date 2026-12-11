//! Rider self-service dispatch (Wave R): the phone-first feed that
//! lets an approved rider see offered deliveries, claim one (CAS —
//! two riders tapping accept cannot both win), and advance it
//! picked-up → delivered. Delivered closes the order, mirroring the
//! admin board.

use axum::{
    Json,
    extract::{Path, State},
};
use ecom_core::{ApiResponse, CoreError};
use uuid::Uuid;

use crate::middleware::auth::AuthUser;
use crate::state::AppState;

/// Resolve the caller's approved rider id (riders only — admins have
/// the board).
async fn require_rider(state: &AppState, auth: &AuthUser) -> Result<Uuid, CoreError> {
    let Ok(uid) = auth.user_id.parse::<Uuid>() else {
        return Err(CoreError::Unauthorized);
    };
    let profile = state
        .rider_profile_repo()
        .get_by_user_id(uid)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("No rider profile — register first".into()))?;
    if auth.role != ecom_core::enums::UserRole::Rider {
        return Err(CoreError::Forbidden("Rider role required".into()));
    }
    if profile.status != ecom_db::repositories::rider_repo::rider_status::APPROVED {
        return Err(CoreError::Forbidden(format!(
            "Rider profile is '{}' — awaiting approval",
            profile.status
        )));
    }
    Ok(profile.id)
}

/// One offer in the rider's feed.
#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub struct DispatchOfferRow {
    pub assignment_id: Uuid,
    pub order_id: Uuid,
    pub order_number: String,
    pub offered_at: chrono::DateTime<chrono::Utc>,
    /// Delivery address snapshot (line1/city/postcode for the run).
    pub delivery_address: Option<serde_json::Value>,
    /// Order total — the rider's payout conversation is with ops, but
    /// showing the basket builds trust.
    pub total: rust_decimal::Decimal,
}

/// `GET /courier/dispatch-offers` — unclaimed deliveries, oldest first.
pub async fn list_offers(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<DispatchOfferRow>>>, CoreError> {
    require_rider(&state, &auth).await?;
    let rows: Vec<DispatchOfferRow> = sqlx::query_as(
        r"SELECT da.id AS assignment_id, o.id AS order_id, o.order_number,
                  da.offered_at, o.delivery_address, o.total
           FROM dispatch_assignments da
           JOIN orders o ON o.id = da.order_id
          WHERE da.status = 'offered'
          ORDER BY da.offered_at ASC
          LIMIT 50",
    )
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rows)))
}

// `POST /courier/dispatch-assignments/{id}/claim` takes no body — the
// caller claims as themselves.
pub async fn claim(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let rider_id = require_rider(&state, &auth).await?;
    let won = ops_dispatch::schema::claim_assignment(state.pool(), id, rider_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !won {
        return Err(CoreError::Conflict(
            "Someone else claimed this delivery first".into(),
        ));
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "assignment_id": id,
        "rider_id": rider_id,
        "status": "accepted",
    }))))
}

/// Verify the caller owns the assignment (riders advance only their
/// own accepted runs).
async fn ensure_owned(
    state: &AppState,
    assignment_id: Uuid,
    rider_id: Uuid,
) -> Result<(), CoreError> {
    let owner: Option<(Option<Uuid>,)> =
        sqlx::query_as("SELECT rider_id FROM dispatch_assignments WHERE id = $1")
            .bind(assignment_id)
            .fetch_optional(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    match owner {
        Some((Some(v),)) if v == rider_id => Ok(()),
        _ => Err(CoreError::Forbidden("Not your delivery".into())),
    }
}

/// `POST /courier/dispatch-assignments/{id}/picked-up`
pub async fn picked_up(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let rider_id = require_rider(&state, &auth).await?;
    ensure_owned(&state, id, rider_id).await?;
    let ok = ops_dispatch::schema::advance_assignment(
        state.pool(),
        id,
        ops_dispatch::assignment::AssignmentStatus::PickedUp,
    )
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    if !ok {
        return Err(CoreError::BadRequest(
            "Cannot advance: wrong current status".into(),
        ));
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "status": "picked_up" }),
    )))
}

/// `POST /courier/dispatch-assignments/{id}/delivered` — advances the
/// assignment and closes the order (`ready_for_collection` →
/// `delivered`).
pub async fn delivered(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let rider_id = require_rider(&state, &auth).await?;
    ensure_owned(&state, id, rider_id).await?;
    let ok = ops_dispatch::schema::advance_assignment(
        state.pool(),
        id,
        ops_dispatch::assignment::AssignmentStatus::Delivered,
    )
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    if !ok {
        return Err(CoreError::BadRequest(
            "Cannot advance: wrong current status".into(),
        ));
    }
    let order_id: (Uuid,) =
        sqlx::query_as("SELECT order_id FROM dispatch_assignments WHERE id = $1")
            .bind(id)
            .fetch_one(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    if let Err(e) = sqlx::query(
        "UPDATE orders SET status = 'delivered', updated_at = now()
          WHERE id = $1 AND status = 'ready_for_collection'",
    )
    .bind(order_id.0)
    .execute(state.pool())
    .await
    {
        tracing::error!(error = %e, order_id = %order_id.0, "rider delivered: order close failed");
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "status": "delivered" }),
    )))
}
