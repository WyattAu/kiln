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
/// Approve, reject, or pay a referral commission.
pub async fn update_referral_status(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path((affiliate_id, _referral_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<UpdateStatusRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let pool = state.pool();

    match body.status.as_str() {
        "approve" => {
            sqlx::query(
                r"UPDATE affiliate_referrals SET status = 'approved', approved_at = NOW()
                 WHERE affiliate_id = $1 AND status = 'pending'",
            )
            .bind(affiliate_id)
            .execute(pool)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
        }
        "pay" => {
            sqlx::query(
                r"UPDATE affiliate_referrals SET status = 'paid', paid_at = NOW()
                 WHERE affiliate_id = $1 AND status = 'approved'",
            )
            .bind(affiliate_id)
            .execute(pool)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
        }
        "reject" => {
            sqlx::query(
                r"UPDATE affiliate_referrals SET status = 'rejected'
                 WHERE affiliate_id = $1 AND status = 'pending'",
            )
            .bind(affiliate_id)
            .execute(pool)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
        }
        _ => {
            return Err(CoreError::BadRequest(
                "Invalid status. Use: approve, reject, pay".into(),
            ));
        }
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({"updated": true}))))
}

/// Record a referral when an order is placed with `ref` parameter.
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
            "Affiliate referral recorded"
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
