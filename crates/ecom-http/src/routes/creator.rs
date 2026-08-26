//! Creator portal routes: application, status, admin review, manual bonuses.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use rust_decimal::Decimal;
use serde::Deserialize;
use uuid::Uuid;

use ecom_core::ApiResponse;
use ecom_db::repositories::creator_repo::CreatorRepo;

use crate::middleware::auth::{AuthUser, RequireAdmin};
use crate::routes::auth::check_step_up;
use crate::state::AppState;
use ecom_core::CoreError;

/// POST /api/v1/account/creator/apply
///
/// Submit a creator application with social links (at least one required).
#[derive(Debug, Deserialize)]
pub struct CreatorApplication {
    /// `[{ "platform": "instagram", "url": "https://…", "handle": "@kp" }]`
    pub social_links: Vec<CreatorSocialLink>,
    pub audience_size: Option<String>,
    pub niche: Option<String>,
    pub display_name: Option<String>,
}

#[derive(Debug, Deserialize, serde::Serialize)]
pub struct CreatorSocialLink {
    pub platform: String,
    pub url: String,
    pub handle: Option<String>,
}

pub async fn apply(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<CreatorApplication>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if body.social_links.is_empty() {
        return Err(CoreError::BadRequest(
            "Add at least one social link to apply".into(),
        ));
    }
    // Basic sanity: each link needs a platform and an https URL.
    for link in &body.social_links {
        if link.platform.trim().is_empty() || !link.url.starts_with("https://") {
            return Err(CoreError::BadRequest(
                "Each social link needs a platform and an https:// URL".into(),
            ));
        }
    }

    let user_id = Uuid::parse_str(&auth.user_id)
        .map_err(|_| CoreError::BadRequest("Invalid user ID".into()))?;
    let repo = CreatorRepo::new(state.pool().clone());
    let links =
        serde_json::to_value(&body.social_links).map_err(|e| CoreError::Internal(e.into()))?;
    let row = repo
        .apply(
            user_id,
            &links,
            body.audience_size.as_deref(),
            body.niche.as_deref(),
            body.display_name.as_deref(),
        )
        .await?;
    let Some(row) = row else {
        return Err(CoreError::Conflict(
            "Your creator application is already approved".into(),
        ));
    };
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "status": row.status,
        "submitted_at": row.updated_at,
    }))))
}

/// GET /api/v1/account/creator — profile status + lifetime earnings.
pub async fn my_profile(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let user_id = Uuid::parse_str(&auth.user_id)
        .map_err(|_| CoreError::BadRequest("Invalid user ID".into()))?;
    let pool = state.pool().clone();
    #[allow(clippy::significant_drop_tightening)]
    let profile = CreatorRepo::new(pool.clone()).get(user_id).await?;
    let earnings: (Decimal,) = sqlx::query_as(
        r"SELECT COALESCE(SUM(amount), 0) FROM store_credit_transactions
            WHERE user_id = $1 AND reason = 'creator_earning'",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    let referral_url = format!(
        "{}/?ref=MYCODE",
        state.config().public_base_url.trim_end_matches('/')
    );
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "profile": profile,
        "lifetime_earnings": earnings.0,
        // The customer referral code IS the creator tracking code — minted
        // on first view of the account referral card; surfaced here for the
        // share panel (filled client-side from /account/referral).
        "referral_url_hint": referral_url,
    }))))
}

// ── Admin ───────────────────────────────────────────────────────────

/// GET /api/v1/admin/creators?status=pending|approved|rejected
pub async fn admin_list(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<ApiResponse<Vec<ecom_db::repositories::creator_repo::CreatorProfileRow>>>, CoreError>
{
    let status = params.get("status").map_or("pending", String::as_str);
    if !matches!(status, "pending" | "approved" | "rejected") {
        return Err(CoreError::BadRequest("Invalid status filter".into()));
    }
    let rows = CreatorRepo::new(state.pool().clone())
        .list_by_status(status, 100)
        .await?;
    Ok(Json(ApiResponse::ok(rows)))
}

#[derive(Debug, Deserialize)]
pub struct ReviewRequest {
    pub note: Option<String>,
}

/// `POST /api/v1/admin/creators/{user_id}/approve`
pub async fn admin_approve(
    auth: RequireAdmin,
    State(state): State<AppState>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<ReviewRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let reviewer = Uuid::parse_str(&auth.0.user_id)
        .map_err(|_| CoreError::BadRequest("Invalid admin ID".into()))?;
    let ok = CreatorRepo::new(state.pool().clone())
        .approve(user_id, reviewer, body.note.as_deref())
        .await?;
    if !ok {
        return Err(CoreError::Conflict(
            "No pending application for this user".into(),
        ));
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({"approved": true}))))
}

/// `POST /api/v1/admin/creators/{user_id}/reject`
pub async fn admin_reject(
    auth: RequireAdmin,
    State(state): State<AppState>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<ReviewRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let reviewer = Uuid::parse_str(&auth.0.user_id)
        .map_err(|_| CoreError::BadRequest("Invalid admin ID".into()))?;
    let ok = CreatorRepo::new(state.pool().clone())
        .reject(user_id, reviewer, body.note.as_deref())
        .await?;
    if !ok {
        return Err(CoreError::Conflict(
            "No pending application for this user".into(),
        ));
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({"rejected": true}))))
}

#[derive(Debug, Deserialize)]
pub struct BonusRequest {
    pub amount: Decimal,
    pub note: Option<String>,
}

/// `POST /api/v1/admin/creators/{user_id}/bonus` — manual campaign bonus.
/// Step-up protected (money movement).
pub async fn admin_bonus(
    auth: RequireAdmin,
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(user_id): Path<Uuid>,
    Json(body): Json<BonusRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    check_step_up(&state, &auth.0, &headers, ecom_auth::OP_ISSUE_REFUND)?;
    if body.amount <= Decimal::ZERO {
        return Err(CoreError::BadRequest("Bonus must be positive".into()));
    }
    // Only approved creators can receive bonuses.
    let repo = CreatorRepo::new(state.pool().clone());
    let Some(profile) = repo.get(user_id).await? else {
        return Err(CoreError::NotFound(
            "No creator profile for this user".into(),
        ));
    };
    if profile.status != "approved" {
        return Err(CoreError::Conflict("Creator is not approved".into()));
    }
    state
        .store_credit()
        .issue(
            user_id,
            body.amount,
            "creator_earning",
            None,
            None,
            body.note.as_deref().or(Some("Creator campaign bonus")),
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({"granted": body.amount}),
    )))
}
