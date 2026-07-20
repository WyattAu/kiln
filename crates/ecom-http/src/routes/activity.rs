use axum::Json;
use axum::extract::{Path, Query, State};
use uuid::Uuid;

use crate::middleware::auth::{RequireAdmin, RequireAdminOrManager};
use crate::state::AppState;
use ecom_core::{ApiResponse, CoreError, PaginationParams};

use ecom_db::repositories::activity_feed_repo;

/// List activity feed entries.
pub async fn list_activity(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(q): Query<PaginationParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(q.per_page());
    let offset = i64::try_from(q.offset()).unwrap_or(0);

    let (items, total) = state
        .activity_feed_repo()
        .list(limit, offset)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": items,
        "total": total,
    }))))
}

/// List activity for a specific entity.
pub async fn list_entity_activity(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path((entity_type, entity_id)): Path<(String, Uuid)>,
) -> Result<Json<ApiResponse<Vec<activity_feed_repo::ActivityFeedRow>>>, CoreError> {
    let items = state
        .activity_feed_repo()
        .list_for_entity(&entity_type, entity_id, 50)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(items)))
}

/// Get recent activity (for live feed polling).
pub async fn recent_activity(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(q): Query<RecentQuery>,
) -> Result<Json<ApiResponse<Vec<activity_feed_repo::ActivityFeedRow>>>, CoreError> {
    let since = q
        .since
        .unwrap_or_else(|| chrono::Utc::now() - chrono::Duration::hours(1));

    let items = state
        .activity_feed_repo()
        .recent(since)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(items)))
}

#[derive(serde::Deserialize)]
pub struct RecentQuery {
    pub since: Option<chrono::DateTime<chrono::Utc>>,
}
