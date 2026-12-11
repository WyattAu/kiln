//! Bulkhead lane for slow, aggregation-heavy endpoints.
//!
//! Analytics rollups, CSV exports, and GDPR data exports can each hold
//! a database connection for seconds. Without a cap, a dashboard with a
//! dozen widgets (or a few operators clicking export) monopolizes the
//! whole pool and starves checkout — the failure mode the Post-gres pool
//! cannot self-protect against, because the pool does not know which
//! queries are "slow".
//!
//! Requests matching [`is_slow_path`] draw from a dedicated semaphore
//! (`MAX_SLOW_REQUESTS`, default 4) instead of the regular admission
//! lane. Beyond the cap they are shed immediately with
//! `429 Too Many Requests` — an operator refreshes the dashboard; a
//! shopper never queues behind an RFM computation.
//!
//! The cap is process-wide and deliberately small: the slow lane exists
//! to bound worst-case pool occupancy, not throughput.

use std::sync::Arc;

use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

/// Whether the request belongs to the slow (bulkhead) lane.
///
/// Match by prefix, precisely:
/// - admin analytics (rollups, forecasts, RFM, cohorts — the 19
///   uncapped aggregations live here)
/// - admin/product/customer exports (full-catalog scans)
/// - GDPR exports (whole-account enumeration)
/// - materialized-view refresh (blocking by nature)
fn is_slow_path(path: &str) -> bool {
    path.starts_with("/api/v1/admin/analytics/")
        || path.starts_with("/api/v1/admin/export")
        || path.starts_with("/api/v1/admin/orders/export")
        || path.starts_with("/api/v1/admin/analytics/refresh")
        || path == "/api/v1/account/export"
        || path.starts_with("/api/v1/gdpr/export")
        || path.starts_with("/api/v1/admin/workers/refresh")
}

fn slow_semaphore() -> &'static Arc<tokio::sync::Semaphore> {
    static SLOW: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    SLOW.get_or_init(|| {
        let permits = std::env::var("MAX_SLOW_REQUESTS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(4);
        tracing::info!(
            slow = permits,
            "bulkhead: max concurrent slow (analytics/export) requests"
        );
        Arc::new(tokio::sync::Semaphore::new(permits))
    })
}

/// The public middleware entry point.
pub async fn bulkhead_guard(req: Request, next: Next) -> Response {
    if !is_slow_path(req.uri().path()) {
        return next.run(req).await;
    }
    let sem = slow_semaphore();
    // Slow handlers are long by definition; queueing beyond the cap only
    // builds latency grids — shed instead (same posture as admission).
    let Ok(permit) = sem.clone().try_acquire_owned() else {
        tracing::warn!(
            path = req.uri().path(),
            available = sem.available_permits(),
            "bulkhead: shedding slow request (cap reached)"
        );
        let mut resp = Response::new(axum::body::Body::empty());
        *resp.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        resp.headers_mut()
            .insert("retry-after", HeaderValue::from_static("5"));
        return resp;
    };

    // Analytics/export responses stream rows once materialized; the
    // permit releases with the BODY (mirrors admission semantics) so a
    // streaming CSV cannot bypass the cap at headers-time.
    let response = next.run(req).await;
    let (parts, body) = response.into_parts();
    let body = http_body_util::BodyExt::map_frame(body, move |frame| {
        let _ = &permit;
        frame
    });
    Response::from_parts(parts, axum::body::Body::new(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::get;
    use http_body_util::BodyExt as _;
    use tower::ServiceExt;

    fn app_with_sem(sem: Arc<tokio::sync::Semaphore>) -> Router {
        Router::new()
            .route("/api/v1/admin/analytics/summary", get(|| async { "ok" }))
            .route("/api/v1/products", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(
                move |req: Request, next: Next| {
                    let held = sem.clone();
                    async move {
                        if !is_slow_path(req.uri().path()) {
                            return next.run(req).await;
                        }
                        let Ok(permit) = held.clone().try_acquire_owned() else {
                            let mut resp = Response::new(axum::body::Body::empty());
                            *resp.status_mut() = StatusCode::TOO_MANY_REQUESTS;
                            resp.headers_mut()
                                .insert("retry-after", HeaderValue::from_static("5"));
                            return resp;
                        };
                        let response = next.run(req).await;
                        let (parts, body) = response.into_parts();
                        let body = http_body_util::BodyExt::map_frame(body, move |frame| {
                            let _ = &permit;
                            frame
                        });
                        Response::from_parts(parts, axum::body::Body::new(body))
                    }
                },
            ))
    }

    fn drain(sem: &Arc<tokio::sync::Semaphore>) -> Vec<tokio::sync::OwnedSemaphorePermit> {
        let mut held = Vec::new();
        while let Ok(p) = sem.clone().try_acquire_owned() {
            held.push(p);
        }
        held
    }

    #[tokio::test]
    async fn slow_path_is_shed_when_cap_reached() {
        let sem = Arc::new(tokio::sync::Semaphore::new(0));
        let _held = drain(&sem);
        let resp = app_with_sem(sem)
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/analytics/summary")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        let _ = resp.into_body().collect().await;
    }

    #[tokio::test]
    async fn regular_path_ignores_the_bulkhead() {
        let sem = Arc::new(tokio::sync::Semaphore::new(0));
        let _held = drain(&sem);
        let resp = app_with_sem(sem)
            .oneshot(
                Request::builder()
                    .uri("/api/v1/products")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let _ = resp.into_body().collect().await;
    }

    #[tokio::test]
    async fn permit_held_until_body_consumed() {
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let resp = app_with_sem(sem.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/analytics/summary")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(sem.available_permits(), 0);
        let _ = resp.into_body().collect().await;
        assert_eq!(sem.available_permits(), 1);
    }

    #[test]
    fn slow_path_detection_matches_the_aggregation_surface() {
        assert!(is_slow_path("/api/v1/admin/analytics/summary"));
        assert!(is_slow_path("/api/v1/admin/analytics/rfm"));
        assert!(is_slow_path("/api/v1/admin/export/customers"));
        assert!(is_slow_path("/api/v1/admin/orders/export"));
        assert!(is_slow_path("/api/v1/account/export"));
        assert!(is_slow_path("/api/v1/gdpr/export/x@y.z"));
        // Not slow: everything a shopper touches.
        assert!(!is_slow_path("/api/v1/products"));
        assert!(!is_slow_path("/api/v1/orders"));
        assert!(!is_slow_path("/api/v1/admin/orders"));
        // Prefix guard: "/admin/analyticsx" (nonexistent path) is NOT
        // captured by the "/admin/analytics/" matcher.
        assert!(!is_slow_path("/api/v1/admin/analyticsx"));
    }
}
