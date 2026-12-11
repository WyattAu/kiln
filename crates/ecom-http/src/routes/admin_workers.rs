//! Admin routes for manually running background worker cycles.
//!
//! These exist for ops tooling and deterministic e2e testing: the workers'
//! natural cadence (hourly/daily) is far too slow for a test or an incident
//! runbook to wait on.

use axum::Json;
use axum::extract::State;
use ecom_core::{ApiResponse, CoreError};
use ecom_worker::{AbandonedCartConfig, AbandonedCartWorker};

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

/// POST /api/v1/admin/workers/abandoned-cart/run
///
/// Runs one abandoned-cart cycle immediately (same code path as the hourly
/// worker: feature gate → candidate scan → promo mint → email send) and
/// returns how many reminders were sent.
///
/// Uses the live app state (pool, config, email globals, email sender), so
/// it behaves exactly like the scheduled cycle — including the
/// `feature_overrides.abandoned_cart` gate. If the flag is off, it returns
/// `sent: 0` without sending anything.
pub async fn run_abandoned_cart_cycle(
    auth: RequireAdmin,
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    // Triggers outbound email bursts: re-authenticate (sudo mode).
    crate::routes::auth::check_step_up(&state, &auth.0, &headers, ecom_auth::OP_WORKER_TRIGGER)?;
    let Some(globals) = state.email_globals().cloned() else {
        return Err(CoreError::BadRequest(
            "Email globals are not configured on this instance".into(),
        ));
    };
    let Some(sender) = state.email_sender().cloned() else {
        return Err(CoreError::BadRequest(
            "Email sender is not configured on this instance".into(),
        ));
    };

    let config = AbandonedCartConfig {
        interval_secs: state.config().abandoned_cart_interval_secs,
        abandonment_hours: state.config().abandoned_cart_hours,
        batch_size: state.config().abandoned_cart_batch_size,
        unsubscribe_secret: state.config().jwt_secret.clone(),
        discount_pct: state.config().abandoned_cart_discount_pct,
        promo_valid_days: state.config().abandoned_cart_promo_valid_days,
    };

    // Same distributed lock as the scheduled cycle: a manual run while the
    // hourly tick is in flight is skipped (`sent: 0`) instead of double-
    // sending the same batch.
    let mut worker =
        AbandonedCartWorker::new(state.pool().clone(), config, globals).with_sender(sender);
    if let Some(lock) = state.worker_lock() {
        worker = worker.with_worker_lock(lock.clone());
    }
    let sent = worker
        .run_cycle()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Abandoned cart cycle failed: {e}")))?;

    tracing::info!(sent, "Admin manually triggered abandoned cart cycle");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "sent": sent,
    }))))
}
