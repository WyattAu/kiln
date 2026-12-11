//! Affiliate program routes.
//!
//! - `GET  /api/v1/affiliates/dashboard` — partner stats (auth required).
//! - `POST /api/v1/admin/affiliates` — create affiliate (admin).
//! - `GET  /api/v1/admin/affiliates` — list affiliates (admin).
//! - `PATCH /api/v1/admin/affiliates/{id}/status` — approve/reject (admin).

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::middleware::auth::{AuthUser, RequireAdminOrManager};
use crate::state::AppState;

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct AffiliateRow {
    pub id: Uuid,
    pub user_id: Option<Uuid>,
    pub code: String,
    pub name: String,
    pub commission_percent: rust_decimal::Decimal,
    pub is_active: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct ReferralStats {
    pub total_referrals: i64,
    pub pending_commission: rust_decimal::Decimal,
    pub approved_commission: rust_decimal::Decimal,
    pub paid_commission: rust_decimal::Decimal,
}

/// GET /api/v1/affiliates/dashboard — partner dashboard stats.
pub async fn affiliate_dashboard(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let pool = state.pool();

    // Find affiliate by user_id
    let affiliate: Option<AffiliateRow> = sqlx::query_as::<_, AffiliateRow>(
        "SELECT * FROM affiliates WHERE user_id = $1 AND is_active = true",
    )
    .bind(auth.user_id.parse::<Uuid>().unwrap_or_default())
    .fetch_optional(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let Some(affiliate) = affiliate else {
        return Err(CoreError::NotFound(
            "No active affiliate account found".into(),
        ));
    };

    let referral_stats = get_referral_stats(pool, affiliate.id).await?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "affiliate": affiliate,
        "stats": referral_stats,
    }))))
}

/// GET /api/v1/admin/affiliates — list all affiliates.
pub async fn list_affiliates(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<AffiliateRow>>>, CoreError> {
    let pool = state.pool();
    let affiliates =
        sqlx::query_as::<_, AffiliateRow>("SELECT * FROM affiliates ORDER BY created_at DESC")
            .fetch_all(pool)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(affiliates)))
}

#[derive(Debug, Deserialize)]
pub struct CreateAffiliateRequest {
    pub code: String,
    pub name: String,
    pub commission_percent: Option<rust_decimal::Decimal>,
    pub user_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateAffiliateRequest {
    pub name: Option<String>,
    pub commission_percent: Option<rust_decimal::Decimal>,
    pub is_active: Option<bool>,
}

/// PATCH /api/v1/admin/affiliates/{id} — update an affiliate.
pub async fn update_affiliate(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateAffiliateRequest>,
) -> Result<Json<ApiResponse<AffiliateRow>>, CoreError> {
    let pool = state.pool();
    let affiliate = sqlx::query_as::<_, AffiliateRow>(
        r"UPDATE affiliates SET
            name = COALESCE($2, name),
            commission_percent = COALESCE($3, commission_percent),
            is_active = COALESCE($4, is_active)
          WHERE id = $1
          RETURNING *",
    )
    .bind(id)
    .bind(&body.name)
    .bind(body.commission_percent)
    .bind(body.is_active)
    .fetch_optional(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?
    .ok_or_else(|| CoreError::NotFound("Affiliate not found".into()))?;

    tracing::info!(affiliate_id = %id, "Affiliate updated");
    Ok(Json(ApiResponse::ok(affiliate)))
}

/// POST /api/v1/admin/affiliates — create an affiliate.
pub async fn create_affiliate(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateAffiliateRequest>,
) -> Result<Json<ApiResponse<AffiliateRow>>, CoreError> {
    let pool = state.pool();
    let commission = body
        .commission_percent
        .unwrap_or_else(|| rust_decimal::Decimal::new(10, 0));

    let affiliate = sqlx::query_as::<_, AffiliateRow>(
        r"INSERT INTO affiliates (user_id, code, name, commission_percent)
         VALUES ($1, UPPER($2), $3, $4)
         RETURNING *",
    )
    .bind(body.user_id)
    .bind(body.code.trim())
    .bind(body.name)
    .bind(commission)
    .fetch_one(pool)
    .await
    .map_err(|e| {
        if e.to_string().contains("unique") {
            CoreError::Conflict("Affiliate code already exists".into())
        } else {
            CoreError::Internal(e.into())
        }
    })?;

    tracing::info!(affiliate_id = %affiliate.id, code = %affiliate.code, "Affiliate created");
    Ok(Json(ApiResponse::ok(affiliate)))
}

#[derive(Debug, Deserialize)]
pub struct UpdateStatusRequest {
    pub status: String, // approve | reject | pay
}

/// PATCH /api/v1/admin/affiliates/{id}/referrals/{referral_id}
/// Approve, reject, or pay a **single** referral commission (identified by
/// `referral_id`). The path also binds the referral to `affiliate_id` for
/// defence-in-depth — a referral belonging to a different affiliate cannot
/// be mutated through this route.
pub async fn update_referral_status(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path((affiliate_id, referral_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<UpdateStatusRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let pool = state.pool();

    // Single-row update scoped by BOTH (affiliate_id, referral_id). Previous
    // implementation ignored `referral_id` and bulk-updated every referral
    // for the affiliate, which silently over-approved/un-paid unrelated
    // commissions on any admin click.
    let rows_affected = match body.status.as_str() {
        "approve" => sqlx::query(
            r"UPDATE affiliate_referrals SET status = 'approved', approved_at = NOW()
                  WHERE id = $1 AND affiliate_id = $2 AND status = 'pending'",
        ),
        "pay" => sqlx::query(
            r"UPDATE affiliate_referrals SET status = 'paid', paid_at = NOW()
                  WHERE id = $1 AND affiliate_id = $2 AND status = 'approved'",
        ),
        "reject" => sqlx::query(
            r"UPDATE affiliate_referrals SET status = 'rejected'
                  WHERE id = $1 AND affiliate_id = $2 AND status = 'pending'",
        ),
        _ => {
            return Err(CoreError::BadRequest(
                "Invalid status. Use: approve, reject, pay".into(),
            ));
        }
    }
    .bind(referral_id)
    .bind(affiliate_id)
    .execute(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?
    .rows_affected();

    if rows_affected == 0 {
        return Err(CoreError::NotFound(
            "Referral not found, does not belong to this affiliate, or is not in a state \
             that allows this transition"
                .into(),
        ));
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "updated": true,
        "referral_id": referral_id,
        "rows_affected": rows_affected,
    }))))
}

/// Record a referral when an order is placed with `ref` parameter.
///
/// **DEPRECATED.** This standalone helper is retained for tests and any
/// out-of-band tooling that needs to back-fill a referral outside the
/// order-creation transaction. Production code paths must record the
/// referral inside [`OrderRepo::create_order_with_items`], which atomically
/// inserts the `affiliate_referrals` row in the same transaction as the
/// order — see [`ecom_db::repositories::CreateOrderInput::referral_code`].
#[allow(dead_code)]
pub async fn record_referral(
    pool: &PgPool,
    ref_code: &str,
    order_id: Uuid,
    order_total: rust_decimal::Decimal,
) -> Result<(), sqlx::Error> {
    // Find affiliate by code
    let affiliate: Option<(Uuid, rust_decimal::Decimal)> = sqlx::query_as(
        "SELECT id, commission_percent FROM affiliates WHERE code = UPPER($1) AND is_active = true",
    )
    .bind(ref_code)
    .fetch_optional(pool)
    .await?;

    if let Some((affiliate_id, commission_percent)) = affiliate {
        let commission = order_total * commission_percent / rust_decimal::Decimal::from(100);
        sqlx::query(
            r"INSERT INTO affiliate_referrals (affiliate_id, order_id, order_total, commission_amount)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (order_id) DO NOTHING",
        )
        .bind(affiliate_id)
        .bind(order_id)
        .bind(order_total)
        .bind(commission)
        .execute(pool)
        .await?;

        tracing::info!(
            affiliate_id = %affiliate_id,
            order_id = %order_id,
            commission = %commission,
            "Affiliate referral recorded (standalone helper)"
        );
    }

    Ok(())
}

async fn get_referral_stats(
    pool: &PgPool,
    affiliate_id: Uuid,
) -> Result<ReferralStats, sqlx::Error> {
    sqlx::query_as::<_, ReferralStats>(
        r"SELECT
            COUNT(*) as total_referrals,
            COALESCE(SUM(CASE WHEN status = 'pending' THEN commission_amount ELSE 0 END), 0) as pending_commission,
            COALESCE(SUM(CASE WHEN status = 'approved' THEN commission_amount ELSE 0 END), 0) as approved_commission,
            COALESCE(SUM(CASE WHEN status = 'paid' THEN commission_amount ELSE 0 END), 0) as paid_commission
          FROM affiliate_referrals
          WHERE affiliate_id = $1",
    )
    .bind(affiliate_id)
    .fetch_one(pool)
    .await
}
