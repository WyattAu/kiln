//! Health check endpoints.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::PgPool;

use crate::circuit_breaker::CircuitBreaker;
use crate::state::AppState;

/// Basic health check.
///
/// Verifies DATABASE connectivity: a liveness probe that reports "ok" while
/// the DB is down keeps keep-alive/Render checks green during a total
/// outage. DB failure → 503 so the monitors and deploy gates see it.
#[utoipa::path(
    get,
    path = "/api/v1/health",
    tag = "health",
    responses(
        (status = 200, description = "Service healthy and DB reachable", body = serde_json::Value),
        (status = 503, description = "Database unreachable")
    )
)]
pub async fn health(State(pool): State<PgPool>) -> Result<Json<Value>, StatusCode> {
    let db_ok = sqlx::query("SELECT 1").execute(&pool).await.is_ok();
    if !db_ok {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    Ok(Json(json!({
        "status": "ok",
        "service": "ecom-server",
        "version": env!("CARGO_PKG_VERSION"),
        // Build-provenance marker (Dockerfile ARG GIT_SHA → ENV): deploy-api
        // compares this against the built commit so a stale/failed image
        // swap can never masquerade as a successful deploy again
        // (the 2026-11-28→29 promotion-never-shipped class).
        "git_sha": std::env::var("GIT_SHA").unwrap_or_else(|_| "unknown".into()),
        "database": "connected",
    })))
}

/// Health check with database connectivity test and pool statistics.
pub async fn health_db(State(pool): State<PgPool>) -> Result<Json<Value>, StatusCode> {
    sqlx::query("SELECT 1")
        .execute(&pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;

    let stats = ecom_db::pool_stats(&pool);

    Ok(Json(json!({
        "status": "ok",
        "database": "connected",
        "pool": stats,
    })))
}

/// Readiness probe using healthkit registry.
///
/// Returns 200 if all registered health checks pass, 503 otherwise.
pub async fn readiness(State(state): State<AppState>) -> Result<Json<Value>, StatusCode> {
    let registry = state.health_registry();
    let (status, checks) = registry
        .check_readiness()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let response = json!({
        "status": status.to_string(),
        "checks": checks.iter().map(|c| json!({
            "name": c.name,
            "status": c.status.to_string(),
            "duration_ms": c.duration.as_millis(),
        })).collect::<Vec<_>>(),
    });

    if status.is_ready() {
        Ok(Json(response))
    } else {
        Err(StatusCode::SERVICE_UNAVAILABLE)
    }
}

/// Diagnostic endpoint showing system status (safe — no secrets exposed).
pub async fn diagnostics(State(state): State<AppState>) -> Json<Value> {
    let config = state.config();
    Json(json!({
        "wallet_configured": !config.wallet_mnemonic.is_empty(),
        "wallet_active": state.wallet().is_some(),
        "email_configured": !config.admin_email.is_empty(),
        "cors_origins": config.cors_origins,
        "redis_url_set": !config.redis_url.is_empty(),
        "cache_backend": state.cache().backend_name(),
        "sentry_dsn_set": !config.sentry_dsn.is_empty(),
    }))
}

/// Circuit breaker status endpoint.
///
/// Returns the current state of all payment provider circuit breakers.
/// Useful for monitoring and debugging payment failures.
pub async fn circuit_breaker_status(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
) -> Json<Value> {
    let cb = state.circuit_breakers();
    Json(json!({
        "fena": cb.for_provider("fena").map(CircuitBreaker::state_str),
        "wallid": cb.for_provider("wallid").map(CircuitBreaker::state_str),
        "stripe": cb.for_provider("stripe").map(CircuitBreaker::state_str),
        "gocardless": cb.for_provider("gocardless").map(CircuitBreaker::state_str),
    }))
}
