//! Admin email campaigns (M2 retention stack).
//!
//! Draft -> send lifecycle over the `email_campaigns` table. Send path
//! uses the kernel `EmailSender` queue to marketing-consented users
//! (excluding suppressed emails) and flips the campaign to `sent` with
//! the recipient count.

use axum::Json;
use axum::extract::{Path, Query, State};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::campaign_repo::CampaignRepo;
use ecom_db::repositories::promo_repo::PromoRepo;
use ecom_worker::campaign_worker::render_campaign;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use anyhow::anyhow;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct CreateCampaignRequest {
    pub name: String,
    pub subject: String,
    pub body_html: String,
    /// Audience segment. Default `all` (every marketing-consented user).
    #[serde(default = "default_segment")]
    pub segment: String,
    /// Optional promo code attached to the campaign (rendered at send).
    pub promo_code_id: Option<Uuid>,
    /// Auto-create a promo code for this campaign with the given
    /// percentage discount (e.g. 15 = 15% off). The code is named
    /// after the campaign slug and valid for `promo_valid_days`.
    pub promo_discount_pct: Option<i64>,
    /// Validity window for the auto-created promo code (default 14).
    pub promo_valid_days: Option<i64>,
}

fn default_segment() -> String {
    "all".to_string()
}

/// `Some(valid name)` for a known segment name, else `None`.
fn valid_segment(segment: &str) -> Option<&'static str> {
    match segment {
        "all" => Some("all"),
        "customers" => Some("customers"),
        "recent_customers" => Some("recent_customers"),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateCampaignRequest {
    pub name: String,
    pub subject: String,
    pub body_html: String,
    #[serde(default = "default_segment")]
    pub segment: String,
    /// Optional promo code attached to the campaign (rendered at send).
    pub promo_code_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct TestSendRequest {
    /// Address to deliver the preview to.
    pub email: String,
}

#[derive(Debug, Deserialize)]
pub struct SendCampaignRequest {
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize)]
pub struct ScheduleRequest {
    /// When to dispatch (UTC). Must be in the future.
    pub scheduled_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize)]
pub struct CampaignSummary {
    pub id: Uuid,
    pub name: String,
    pub subject: String,
    pub status: String,
    pub segment: String,
    pub promo_code_id: Option<Uuid>,
    pub promo_code: Option<String>,
    pub recipient_count: i32,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub sent_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// GET /api/v1/admin/campaigns
pub async fn list_campaigns(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<CampaignSummary>>>, CoreError> {
    let repo = CampaignRepo::new(state.pool().clone());
    let rows = repo
        .list()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let items: Vec<CampaignSummary> = rows
        .iter()
        .map(|c| CampaignSummary {
            id: c.id,
            name: c.name.clone(),
            subject: c.subject.clone(),
            status: c.status.clone(),
            segment: c.segment.clone(),
            promo_code_id: c.promo_code_id,
            promo_code: c.promo_code.clone(),
            recipient_count: c.recipient_count,
            created_at: c.created_at,
            sent_at: c.sent_at,
        })
        .collect();
    Ok(Json(ApiResponse::ok(items)))
}

/// POST /api/v1/admin/campaigns — create a draft.
pub async fn create_campaign(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<CreateCampaignRequest>,
) -> Result<Json<ApiResponse<CampaignSummary>>, CoreError> {
    if body.name.trim().is_empty() || body.subject.trim().is_empty() {
        return Err(CoreError::BadRequest(
            "name and subject are required".into(),
        ));
    }
    let Some(segment) = valid_segment(&body.segment) else {
        return Err(CoreError::BadRequest(
            "segment must be one of: all, customers, recent_customers".into(),
        ));
    };
    if let Some(pid) = body.promo_code_id {
        let promo = PromoRepo::new(state.pool().clone());
        let row = promo
            .find_by_id(pid)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?
            .ok_or_else(|| CoreError::BadRequest("promo code not found".into()))?;
        if !row.is_active {
            return Err(CoreError::BadRequest("promo code is not active".into()));
        }
    }
    // Auto-create a promo code if requested (G-CORE-05: scheduled
    // promotions). The code is named after the campaign slug + a
    // random suffix, valid for promo_valid_days (default 14).
    let promo_code_id = if body.promo_discount_pct.is_some() {
        let pct = body.promo_discount_pct.unwrap();
        if !(1..=100).contains(&pct) {
            return Err(CoreError::BadRequest(
                "promo_discount_pct must be 1..=100".into(),
            ));
        }
        let valid_days = body.promo_valid_days.unwrap_or(14);
        if !(1..=365).contains(&valid_days) {
            return Err(CoreError::BadRequest(
                "promo_valid_days must be 1..=365".into(),
            ));
        }
        let slug_suffix = body
            .name
            .trim()
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-')
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("-");
        let code_suffix = &uuid::Uuid::new_v4().simple().to_string()[..6];
        let code = format!("{}-{}", slug_suffix, code_suffix).to_uppercase();
        let discount_value = rust_decimal::Decimal::from(pct);
        let valid_until = chrono::Utc::now() + chrono::Duration::days(valid_days);
        let promo = PromoRepo::new(state.pool().clone());
        let promo_row = promo
            .create(ecom_db::repositories::promo_repo::CreatePromoCode {
                code,
                description: Some(format!("Auto-created for campaign: {}", body.name.trim())),
                discount_type: "percentage".into(),
                discount_value: rust_decimal::Decimal::from(pct),
                min_order_amount: None,
                max_discount_amount: None,
                max_uses: None,
                max_uses_per_customer: Some(1),
                valid_from: Some(chrono::Utc::now()),
                valid_until: Some(valid_until),
                applicable_category: None,
                is_active: true,
                target_sku: None,
            })
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
        Some(promo_row.id)
    } else {
        body.promo_code_id
    };
    let repo = CampaignRepo::new(state.pool().clone());
    let row = repo
        .create(
            body.name.trim(),
            body.subject.trim(),
            &body.body_html,
            segment,
            body.promo_code_id,
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(CampaignSummary {
        id: row.id,
        name: row.name,
        subject: row.subject,
        status: row.status,
        segment: row.segment,
        promo_code_id: row.promo_code_id,
        promo_code: row.promo_code,
        recipient_count: row.recipient_count,
        created_at: row.created_at,
        sent_at: row.sent_at,
    })))
}

/// DELETE /api/v1/admin/campaigns/{id} — delete a draft only.
pub async fn delete_campaign(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = CampaignRepo::new(state.pool().clone());
    let deleted = repo
        .delete_draft(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if deleted {
        Ok(Json(ApiResponse::ok(
            serde_json::json!({ "deleted": true }),
        )))
    } else {
        Err(CoreError::BadRequest(
            "only draft campaigns can be deleted".into(),
        ))
    }
}

/// PUT /api/v1/admin/campaigns/{id} — edit a draft (name/subject/body/
/// segment). Sent campaigns are immutable.
pub async fn update_campaign(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateCampaignRequest>,
) -> Result<Json<ApiResponse<CampaignSummary>>, CoreError> {
    if body.name.trim().is_empty() || body.subject.trim().is_empty() {
        return Err(CoreError::BadRequest(
            "name and subject are required".into(),
        ));
    }
    let Some(segment) = valid_segment(&body.segment) else {
        return Err(CoreError::BadRequest(
            "segment must be one of: all, customers, recent_customers".into(),
        ));
    };
    let repo = CampaignRepo::new(state.pool().clone());
    if let Some(pid) = body.promo_code_id {
        let promo = PromoRepo::new(state.pool().clone());
        let row = promo
            .find_by_id(pid)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?
            .ok_or_else(|| CoreError::BadRequest("promo code not found".into()))?;
        if !row.is_active {
            return Err(CoreError::BadRequest("promo code is not active".into()));
        }
    }
    let updated = repo
        .update_draft(
            id,
            body.name.trim(),
            body.subject.trim(),
            &body.body_html,
            segment,
            body.promo_code_id,
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !updated {
        return Err(CoreError::BadRequest(
            "only draft campaigns can be edited".into(),
        ));
    }
    let row = repo
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::BadRequest("campaign not found".into()))?;
    Ok(Json(ApiResponse::ok(CampaignSummary {
        id: row.id,
        name: row.name,
        subject: row.subject,
        status: row.status,
        segment: row.segment,
        promo_code_id: row.promo_code_id,
        promo_code: row.promo_code,
        recipient_count: row.recipient_count,
        created_at: row.created_at,
        sent_at: row.sent_at,
    })))
}

/// POST /api/v1/admin/campaigns/{id}/duplicate — clone any campaign as a
/// new draft named "<name> (copy)".
pub async fn duplicate_campaign(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<CampaignSummary>>, CoreError> {
    let repo = CampaignRepo::new(state.pool().clone());
    let row = repo
        .duplicate(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::BadRequest("campaign not found".into()))?;
    Ok(Json(ApiResponse::ok(CampaignSummary {
        id: row.id,
        name: row.name,
        subject: row.subject,
        status: row.status,
        segment: row.segment,
        promo_code_id: row.promo_code_id,
        promo_code: row.promo_code,
        recipient_count: row.recipient_count,
        created_at: row.created_at,
        sent_at: row.sent_at,
    })))
}

/// POST /api/v1/admin/campaigns/{id}/test — deliver the campaign to one
/// address as a preview. Does not change the campaign lifecycle.
pub async fn test_send_campaign(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<TestSendRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let email = body.email.trim();
    if email.is_empty() || !email.contains('@') {
        return Err(CoreError::BadRequest("a valid email is required".into()));
    }
    let repo = CampaignRepo::new(state.pool().clone());
    let row = repo
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::BadRequest("campaign not found".into()))?;
    if row.status == "sending" {
        return Err(CoreError::BadRequest(
            "cannot test a campaign mid-send".into(),
        ));
    }
    let Some(sender) = state.email_sender() else {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "email sender not configured on this deployment"
        )));
    };
    let (subject, body_html) =
        render_campaign(&row.subject, &row.body_html, row.promo_code.as_deref());
    sender
        .send(email, &format!("[TEST] {subject}"), &body_html)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "campaign_id": id,
        "test_sent_to": email,
    }))))
}

/// GET /api/v1/admin/campaigns/{id} — full campaign (includes body HTML
/// for the edit flow).
pub async fn get_campaign(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = CampaignRepo::new(state.pool().clone());
    let row = repo
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::BadRequest("campaign not found".into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": row.id,
        "name": row.name,
        "subject": row.subject,
        "body_html": row.body_html,
        "status": row.status,
        "segment": row.segment,
        "promo_code_id": row.promo_code_id,
        "promo_code": row.promo_code,
        "recipient_count": row.recipient_count,
        "created_at": row.created_at,
        "sent_at": row.sent_at,
    }))))
}

/// POST /api/v1/admin/campaigns/{id}/preview — rendered subject/body with
/// the promo code substituted. No side effects.
pub async fn preview_campaign(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = CampaignRepo::new(state.pool().clone());
    let row = repo
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::BadRequest("campaign not found".into()))?;
    let (subject, body_html) =
        render_campaign(&row.subject, &row.body_html, row.promo_code.as_deref());
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "campaign_id": id,
        "subject": subject,
        "body_html": body_html,
        "promo_code": row.promo_code,
    }))))
}

/// GET /api/v1/admin/campaigns/{id}/stats — send facts plus, when a
/// promo code is attached, redemption attribution (usages of that code).
pub async fn campaign_stats(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    use rust_decimal::Decimal;
    let repo = CampaignRepo::new(state.pool().clone());
    let row = repo
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::BadRequest("campaign not found".into()))?;

    let promo = match row.promo_code_id {
        Some(pid) => {
            let agg: (i64, Decimal, i64, Option<Decimal>) = sqlx::query_as(
                r#"SELECT COUNT(*)::bigint AS uses,
                          COALESCE(SUM(u.discount_applied), 0) AS discount_total,
                          COUNT(DISTINCT u.user_email)::bigint AS customers,
                          COALESCE(SUM(o.total) FILTER (
                              WHERE o.status IN ('paid', 'processing',
                                                 'shipped', 'delivered')), 0) AS revenue
                     FROM promo_code_usages u
                     LEFT JOIN orders o ON o.id = u.order_id
                    WHERE u.promo_code_id = $1"#,
            )
            .bind(pid)
            .fetch_one(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
            Some(serde_json::json!({
                "promo_code_id": pid,
                "code": row.promo_code,
                "uses": agg.0,
                "customers": agg.2,
                "discount_total": agg.1.to_string(),
                "attributed_revenue": agg.3.map(|v| v.to_string()),
            }))
        }
        None => None,
    };

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "campaign_id": id,
        "status": row.status,
        "segment": row.segment,
        "recipient_count": row.recipient_count,
        "sent_at": row.sent_at,
        "promo": promo,
    }))))
}

/// POST /api/v1/admin/campaigns/{id}/schedule — schedule a draft for a
/// future send (dispatched by the campaign worker when due).
pub async fn schedule_campaign(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<ScheduleRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if body.scheduled_at <= chrono::Utc::now() {
        return Err(CoreError::BadRequest(
            "scheduled_at must be in the future".into(),
        ));
    }
    let repo = CampaignRepo::new(state.pool().clone());
    let scheduled = repo
        .schedule(id, body.scheduled_at)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !scheduled {
        return Err(CoreError::BadRequest(
            "only draft campaigns can be scheduled".into(),
        ));
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "campaign_id": id,
        "status": "scheduled",
        "scheduled_at": body.scheduled_at,
    }))))
}

/// DELETE /api/v1/admin/campaigns/{id}/schedule — cancel a schedule,
/// returning the campaign to draft.
pub async fn cancel_schedule(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = CampaignRepo::new(state.pool().clone());
    let cancelled = repo
        .clear_schedule(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !cancelled {
        return Err(CoreError::BadRequest("campaign is not scheduled".into()));
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "campaign_id": id, "status": "draft" }),
    )))
}

/// POST /api/v1/admin/campaigns/{id}/send — send to all
/// marketing-consented users (excluding suppressed emails).
///
/// `dry_run` reports the recipient count without sending.
pub async fn send_campaign(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<SendCampaignRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = CampaignRepo::new(state.pool().clone());
    let row = repo
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::BadRequest("campaign not found".into()))?;

    if row.status != "draft" {
        return Err(CoreError::BadRequest(
            "only draft campaigns can be sent".into(),
        ));
    }

    let recipients = repo
        .marketing_recipients(&row.segment)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let recipient_count = i32::try_from(recipients.len())
        .map_err(|_| CoreError::BadRequest("recipient count overflow".into()))?;

    if body.dry_run {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "campaign_id": id,
            "dry_run": true,
            "recipient_count": recipient_count,
        }))));
    }

    let Some(sender) = state.email_sender() else {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "email sender not configured on this deployment"
        )));
    };

    repo.mark_sending(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    let mut sent = 0u32;
    let mut failed = 0u32;
    let (subject, body_html) =
        render_campaign(&row.subject, &row.body_html, row.promo_code.as_deref());
    for recipient in &recipients {
        match sender.send(&recipient.email, &subject, &body_html).await {
            Ok(()) => sent += 1,
            Err(e) => {
                failed += 1;
                tracing::warn!(
                    campaign = %id,
                    recipient = %recipient.email,
                    error = %e,
                    "campaign email send failed"
                );
            }
        }
    }

    let final_status = if failed == 0 { "sent" } else { "failed" };
    repo.mark_sent(id, recipient_count)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if final_status == "failed" {
        repo.mark_failed(id)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    }

    tracing::info!(
        campaign = %id,
        sent = sent,
        failed = failed,
        "email campaign send complete"
    );

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "campaign_id": id,
        "status": final_status,
        "recipient_count": recipient_count,
        "sent": sent,
        "failed": failed,
    }))))
}
