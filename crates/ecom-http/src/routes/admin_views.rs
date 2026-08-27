//! Admin saved blotter views: per-admin named filters/sort/column layouts
//! for the terminal's dense tables (order blotter first, general shape for
//! every future blotter surface).

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use ecom_core::{ApiResponse, CoreError};

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct SavedViewRow {
    pub id: Uuid,
    pub admin_user_id: Uuid,
    pub surface: String,
    pub name: String,
    /// Arbitrary blotter payload: {"filters":…, "sort":…, "columns":…}
    pub view_config: serde_json::Value,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateSavedView {
    pub surface: String,
    pub name: String,
    pub view_config: serde_json::Value,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSavedView {
    pub name: Option<String>,
    pub view_config: Option<serde_json::Value>,
}

/// `GET /api/v1/admin/views/{surface}` — list the caller's saved views for
/// a blotter surface, newest first.
pub async fn list_views(
    auth: RequireAdmin,
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<ApiResponse<Vec<SavedViewRow>>>, CoreError> {
    let surface = params.get("surface").cloned().unwrap_or_default();
    let admin = Uuid::parse_str(&auth.0.user_id)
        .map_err(|_| CoreError::BadRequest("Invalid admin id".into()))?;
    let rows = sqlx::query_as::<_, SavedViewRow>(
        r"SELECT * FROM admin_saved_views
           WHERE admin_user_id = $1 AND surface = $2
           ORDER BY updated_at DESC",
    )
    .bind(admin)
    .bind(&surface)
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rows)))
}

/// `POST /api/v1/admin/views` — create a saved view.
pub async fn create_view(
    auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<CreateSavedView>,
) -> Result<Json<ApiResponse<SavedViewRow>>, CoreError> {
    let admin = Uuid::parse_str(&auth.0.user_id)
        .map_err(|_| CoreError::BadRequest("Invalid admin id".into()))?;
    if body.name.trim().is_empty() || body.surface.trim().is_empty() {
        return Err(CoreError::BadRequest(
            "surface and name are required".into(),
        ));
    }
    let row = sqlx::query_as::<_, SavedViewRow>(
        r"INSERT INTO admin_saved_views (admin_user_id, surface, name, view_config)
           VALUES ($1, $2, $3, $4)
           ON CONFLICT (admin_user_id, surface, name) DO UPDATE
             SET view_config = EXCLUDED.view_config, updated_at = now()
           RETURNING *",
    )
    .bind(admin)
    .bind(body.surface.trim())
    .bind(body.name.trim())
    .bind(&body.view_config)
    .fetch_one(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(row)))
}

/// `PATCH /api/v1/admin/views/{id}` — update config/name.
pub async fn update_view(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateSavedView>,
) -> Result<Json<ApiResponse<SavedViewRow>>, CoreError> {
    let row = sqlx::query_as::<_, SavedViewRow>(
        r"UPDATE admin_saved_views
              SET name = COALESCE($2, name),
                  view_config = COALESCE($3, view_config),
                  updated_at = now()
            WHERE id = $1
          RETURNING *",
    )
    .bind(id)
    .bind(
        body.name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    )
    .bind(body.view_config.as_ref())
    .fetch_optional(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?
    .ok_or_else(|| CoreError::NotFound("View not found".into()))?;
    Ok(Json(ApiResponse::ok(row)))
}

/// `DELETE /api/v1/admin/views/{id}`.
pub async fn delete_view(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    sqlx::query("DELETE FROM admin_saved_views WHERE id = $1")
        .bind(id)
        .execute(state.pool())
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({"deleted": true}))))
}
