use axum::Json;
use axum::extract::State;
use ecom_core::{ApiResponse, CoreError};
use serde::Deserialize;
use serde_json::json;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

/// POST /api/v1/analytics/consent — cookie-banner decision (public, best-effort).
///
/// Stores ONLY the aggregate choice + category flags. No IP, no user id, no
/// cookies are captured or persisted. `credentials: 'omit'` on the client
/// guarantees the consent cookie itself never rides along.
#[derive(Debug, Deserialize)]
pub struct ConsentEventRequest {
    pub choice: String,
    pub analytics: bool,
    pub marketing: bool,
    pub functional: bool,
}

/// Valid choices recorded by the cookie banner.
const VALID_CHOICES: [&str; 3] = ["accept_all", "reject_all", "partial"];

#[must_use]
pub fn is_valid_choice(choice: &str) -> bool {
    VALID_CHOICES.contains(&choice)
}

pub async fn record_consent(
    State(state): State<AppState>,
    Json(body): Json<ConsentEventRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    // Validate the choice string to keep the stats buckets clean.
    if !is_valid_choice(&body.choice) {
        return Err(CoreError::BadRequest(
            "choice must be one of: accept_all, reject_all, partial".into(),
        ));
    }

    sqlx::query(
        "INSERT INTO consent_events (choice, analytics, marketing, functional) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(&body.choice)
    .bind(body.analytics)
    .bind(body.marketing)
    .bind(body.functional)
    .execute(state.pool())
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "failed to record consent event");
        CoreError::Internal(e.into())
    })?;

    Ok(Json(ApiResponse::ok(json!({ "success": true }))))
}

/// GET /api/v1/admin/analytics/consent — aggregate consent stats (last 30 days).
pub async fn consent_stats(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let pool = state.pool();

    let (accept_all, reject_all, partial, total): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT \
            COUNT(*) FILTER (WHERE choice = 'accept_all'), \
            COUNT(*) FILTER (WHERE choice = 'reject_all'), \
            COUNT(*) FILTER (WHERE choice = 'partial'), \
            COUNT(*) \
         FROM consent_events \
         WHERE created_at >= date_trunc('day', now()) - interval '30 days'",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "failed to query consent totals");
        CoreError::Internal(e.into())
    })?;

    let (analytics_yes, marketing_yes, functional_yes): (i64, i64, i64) = sqlx::query_as(
        "SELECT \
            COUNT(*) FILTER (WHERE analytics), \
            COUNT(*) FILTER (WHERE marketing), \
            COUNT(*) FILTER (WHERE functional) \
         FROM consent_events \
         WHERE created_at >= date_trunc('day', now()) - interval '30 days'",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "failed to query consent category rates");
        CoreError::Internal(e.into())
    })?;

    let daily: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        "SELECT \
            to_char(date_trunc('day', created_at), 'YYYY-MM-DD') AS date, \
            COUNT(*) FILTER (WHERE choice = 'accept_all'), \
            COUNT(*) FILTER (WHERE choice = 'reject_all'), \
            COUNT(*) FILTER (WHERE choice = 'partial') \
         FROM consent_events \
         WHERE created_at >= date_trunc('day', now()) - interval '30 days' \
         GROUP BY date_trunc('day', created_at) \
         ORDER BY date_trunc('day', created_at)",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "failed to query consent daily breakdown");
        CoreError::Internal(e.into())
    })?;

    #[allow(clippy::cast_precision_loss)]
    let pct = |n: i64| -> f64 {
        if total == 0 {
            0.0
        } else {
            (n as f64 / total as f64) * 100.0
        }
    };

    Ok(Json(ApiResponse::ok(json!({
        "totals": {
            "accept_all": accept_all,
            "reject_all": reject_all,
            "partial": partial,
            "total": total,
        },
        "percentages": {
            "accept_all": pct(accept_all),
            "reject_all": pct(reject_all),
            "partial": pct(partial),
        },
        "category_rates": {
            "analytics": pct(analytics_yes),
            "marketing": pct(marketing_yes),
            "functional": pct(functional_yes),
        },
        "daily": daily
            .into_iter()
            .map(|(date, a, r, p)| json!({ "date": date, "accept_all": a, "reject_all": r, "partial": p }))
            .collect::<Vec<_>>(),
    }))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_choices_are_accepted() {
        for choice in ["accept_all", "reject_all", "partial"] {
            assert!(is_valid_choice(choice), "{choice} should be valid");
        }
    }

    #[test]
    fn invalid_choices_are_rejected() {
        for choice in ["", "accept", "ALL", "partial ", "accept_all ", "reject all"] {
            assert!(!is_valid_choice(choice), "{choice:?} should be invalid");
        }
    }
}
