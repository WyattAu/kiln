//! Admission control (load-shedding) for burst traffic.
//!
//! Dinner-rush / flash-sale traffic spikes are rejected early with
//! `429 Too Many Requests` + `Retry-After` once in-flight request
//! concurrency exceeds the cap — instead of queueing behind a shared
//! executor until latency collapses for everyone (the HFT principle:
//! shed load at the edge, keep p99 bounded for admitted work).
//!
//! The concurrency cap is process-wide (shared across all routes except
//! the exempted health/metrics endpoints, which monitoring must always
//! reach). Configure with `MAX_CONCURRENT_REQUESTS` (default 64 —
//! sized for a small container; raise for larger instances).

use std::sync::Arc;

use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use ecom_core::CoreError;

/// Paths that must never be shed: liveness probes and monitoring.
const ALWAYS_ADMITTED: &[&str] = &["/health", "/api/v1/health", "/metrics", "/api/v1/metrics"];

fn global_semaphore() -> &'static Arc<tokio::sync::Semaphore> {
    static SEM: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    SEM.get_or_init(|| {
        let permits = std::env::var("MAX_CONCURRENT_REQUESTS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(64);
        tracing::info!(permits, "admission control: max concurrent requests");
        Arc::new(tokio::sync::Semaphore::new(permits))
    })
}

/// The public middleware entry point for production routing.
/// Delegates to [`admission_guard_inner`] with the global semaphore.
pub async fn admission_guard(req: Request, next: Next) -> Response {
    admission_guard_with(global_semaphore(), req, next).await
}

/// Admission guard using an injected semaphore — makes tests hermetic.
/// The `axum::middleware::from_fn` adapter below is the public
/// middleware entry point that uses the global semaphore; tests should
/// call this function directly with a fresh semaphore.
async fn admission_guard_with(
    sem: &Arc<tokio::sync::Semaphore>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if ALWAYS_ADMITTED.contains(&path) {
        return next.run(req).await;
    }

    let Ok(permit) = sem.clone().try_acquire_owned() else {
        tracing::warn!(
            path,
            available = sem.available_permits(),
            "admission control: shedding request (concurrency cap reached)"
        );
        let mut resp = Response::new(axum::body::Body::empty());
        *resp.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        resp.headers_mut()
            .insert("retry-after", HeaderValue::from_static("2"));
        return resp;
    };

    let response = next.run(req).await;
    drop(permit);
    response
}

/// Ensures [`CoreError`] remains importable for future richer bodies.
#[allow(dead_code)]
fn _error_type_check(err: CoreError) -> Response {
    err.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::get;
    use http_body_util::BodyExt as _;
    use tower::ServiceExt;

    #[tokio::test]
    async fn health_is_never_shed() {
        // Even with a fully drained semaphore, health must pass.
        let sem = Arc::new(tokio::sync::Semaphore::new(0));
        let mut held: Vec<_> = Vec::new();
        while let Ok(p) = sem.clone().try_acquire_owned() {
            held.push(p);
        }
        assert!(sem.clone().try_acquire_owned().is_err());

        let app = Router::new()
            .route("/api/v1/health", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(move |req, next| {
                let sem = sem.clone();
                async move { admission_guard_with(&sem, req, next).await }
            }));
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/health")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn shed_returns_429_with_retry_after() {
        // Use a fresh semaphore per test — no cross-test state bleed.
        let sem = Arc::new(tokio::sync::Semaphore::new(0));
        let mut held: Vec<_> = Vec::new();
        while let Ok(p) = sem.clone().try_acquire_owned() {
            held.push(p);
        }
        assert!(sem.clone().try_acquire_owned().is_err());

        let app = Router::new()
            .route("/api/v1/products", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn({
                let sem = sem.clone();
                move |req, next| {
                    let sem = sem.clone();
                    async move { admission_guard_with(&sem, req, next).await }
                }
            }));
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/products")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            resp.headers().get("retry-after"),
            Some(&HeaderValue::from_static("2"))
        );
        let _ = resp.into_body().collect().await;
    }

    #[tokio::test]
    async fn admitted_request_passes() {
        let sem = Arc::new(tokio::sync::Semaphore::new(2));
        let app = Router::new()
            .route("/api/v1/products", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn({
                let sem = sem.clone();
                move |req, next| {
                    let sem = sem.clone();
                    async move { admission_guard_with(&sem, req, next).await }
                }
            }));
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/products")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
}
