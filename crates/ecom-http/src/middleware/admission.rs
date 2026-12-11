//! Admission control (load-shedding) for burst traffic.
//!
//! Dinner-rush / flash-sale traffic spikes are rejected early with
//! `429 Too Many Requests` + `Retry-After` once in-flight request
//! concurrency exceeds the cap — instead of queueing behind a shared
//! executor until latency collapses for everyone (the HFT principle:
//! shed load at the edge, keep p99 bounded for admitted work).
//!
//! Two independent lanes keep long-lived connections from starving the
//! regular lane (a small handful of SSE terminals used to pin the whole
//! pool for the life of the connection, shedding every shopper):
//!
//! - **streaming** — Server-Sent-Events and WebSocket upgrades. These
//!   hold a connection open for minutes/hours by design, so they draw
//!   from a tiny dedicated semaphore (`MAX_STREAMING_REQUESTS`, default
//!   32) that regular traffic can never consume.
//! - **regular** — everything else (`MAX_CONCURRENT_REQUESTS`, default
//!   64), sized for short request/response cycles.
//!
//! In both lanes a permit is released only when the response BODY
//! finishes — not when the handler returns. For a streaming response the
//! handler returns at the headers (within milliseconds), so a
//! headers-time release would free the permit while the connection is
//! still live: unlimited streams would then bypass admission entirely.
//!
//! The concurrency caps are process-wide (shared across all routes except
//! the exempted health/metrics endpoints, which monitoring must always
//! reach).

use std::sync::Arc;

use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use ecom_core::CoreError;

/// Paths that must never be shed: liveness probes and monitoring.
const ALWAYS_ADMITTED: &[&str] = &["/health", "/api/v1/health", "/metrics", "/api/v1/metrics"];

/// Whether the request belongs to the streaming (long-lived) admission lane.
/// Deliberately precise: `/api/v1/payments/{id}` and friends are short
/// request/response cycles and must stay on the regular lane — only the
/// `/stream` SSE variants move lanes.
fn is_streaming_path(path: &str) -> bool {
    path == "/api/v1/admin/stream"
        || path == "/api/v1/realtime/ws"
        || (path.starts_with("/api/v1/payments/") && path.ends_with("/stream"))
}

#[derive(Clone, Copy)]
struct Lanes {
    regular: &'static Arc<tokio::sync::Semaphore>,
    streaming: &'static Arc<tokio::sync::Semaphore>,
}

/// Both lane semaphores, lazily initialized from the environment.
fn lanes() -> Lanes {
    static LANES: std::sync::OnceLock<Lanes> = std::sync::OnceLock::new();
    *LANES.get_or_init(|| {
        let regular_permits = std::env::var("MAX_CONCURRENT_REQUESTS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(64);
        let streaming_permits = std::env::var("MAX_STREAMING_REQUESTS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(32);
        tracing::info!(
            regular = regular_permits,
            streaming = streaming_permits,
            "admission control: max concurrent requests (regular + streaming lanes)"
        );
        Lanes {
            regular: Box::leak(Box::new(Arc::new(tokio::sync::Semaphore::new(
                regular_permits,
            )))),
            streaming: Box::leak(Box::new(Arc::new(tokio::sync::Semaphore::new(
                streaming_permits,
            )))),
        }
    })
}

/// The public middleware entry point for production routing.
/// Delegates to [`admission_guard_with`] with the global lanes.
pub async fn admission_guard(req: Request, next: Next) -> Response {
    let lane_set = lanes();
    admission_guard_with(lane_set.regular, lane_set.streaming, req, next).await
}

/// Admission guard using injected lane semaphores — makes tests hermetic.
/// The `axum::middleware::from_fn` adapter below is the public
/// middleware entry point that uses the global lanes; tests should
/// call this function directly with fresh semaphores.
async fn admission_guard_with(
    regular: &Arc<tokio::sync::Semaphore>,
    streaming: &Arc<tokio::sync::Semaphore>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if ALWAYS_ADMITTED.contains(&path) {
        return next.run(req).await;
    }

    let lane = if is_streaming_path(path) {
        streaming
    } else {
        regular
    };
    let Ok(permit) = lane.clone().try_acquire_owned() else {
        tracing::warn!(
            path,
            streaming = std::ptr::eq(lane, streaming),
            available = lane.available_permits(),
            "admission control: shedding request (concurrency cap reached)"
        );
        let mut resp = Response::new(axum::body::Body::empty());
        *resp.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        resp.headers_mut()
            .insert("retry-after", HeaderValue::from_static("2"));
        return resp;
    };

    // Release on BODY completion, not handler return: a streaming handler
    // returns at the headers while the connection stays live for minutes.
    // The permit is captured by the frame-mapping closure, which is part of
    // the response body — so it drops exactly when the body drops (stream
    // end OR client disconnect), releasing the lane precisely once.
    // (Releasing at handler-return would let unlimited streams bypass
    // admission entirely; moving the permit out inside the closure would
    // release it on the first frame, mid-stream.)
    let response = next.run(req).await;
    let (parts, body) = response.into_parts();
    let body = http_body_util::BodyExt::map_frame(body, move |frame| {
        // The closure OWNS the permit for the body's lifetime; borrowing it
        // per frame keeps the ownership explicit. Released when the body
        // (and this closure) drops — stream end or disconnect.
        let _ = &permit;
        frame
    });
    // `map_frame` wraps the body type; rebox so the fn returns the
    // canonical `Response<axum::body::Body>`.
    Response::from_parts(parts, axum::body::Body::new(body))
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

    /// Builds a router with both admission lanes injected. Each request
    /// clones the lane Arcs into the `from_fn` closure, mirroring production.
    fn app_with_lanes(
        regular: Arc<tokio::sync::Semaphore>,
        streaming: Arc<tokio::sync::Semaphore>,
    ) -> Router {
        Router::new()
            .route("/api/v1/products", get(|| async { "ok" }))
            .route("/api/v1/health", get(|| async { "ok" }))
            .route("/api/v1/admin/stream", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(move |req, next| {
                let regular = regular.clone();
                let streaming = streaming.clone();
                async move { admission_guard_with(&regular, &streaming, req, next).await }
            }))
    }

    /// Drains every permit from `sem`, keeping them alive in `held`.
    fn drain(sem: &Arc<tokio::sync::Semaphore>, held: &mut Vec<tokio::sync::OwnedSemaphorePermit>) {
        while let Ok(p) = sem.clone().try_acquire_owned() {
            held.push(p);
        }
        assert!(sem.clone().try_acquire_owned().is_err());
    }

    #[tokio::test]
    async fn health_is_never_shed() {
        // Even with a fully drained semaphore, health must pass.
        let regular = Arc::new(tokio::sync::Semaphore::new(0));
        let streaming = Arc::new(tokio::sync::Semaphore::new(0));
        let mut held: Vec<_> = Vec::new();
        drain(&regular, &mut held);
        drain(&streaming, &mut held);

        let resp = app_with_lanes(regular, streaming)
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
        // Use fresh semaphores per test — no cross-test state bleed.
        let regular = Arc::new(tokio::sync::Semaphore::new(0));
        let streaming = Arc::new(tokio::sync::Semaphore::new(4));
        let mut held: Vec<_> = Vec::new();
        drain(&regular, &mut held);

        let resp = app_with_lanes(regular, streaming)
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
        let regular = Arc::new(tokio::sync::Semaphore::new(2));
        let streaming = Arc::new(tokio::sync::Semaphore::new(2));
        let resp = app_with_lanes(regular.clone(), streaming)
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
        // The permit is back after the body completes.
        assert_eq!(regular.available_permits(), 2);
    }

    #[tokio::test]
    async fn streaming_lane_is_isolated_from_regular_exhaustion() {
        // Regular lane fully consumed by short requests — an SSE terminal
        // must still be admitted (this is the OOM-era failure mode: three
        // terminals pinned the single pool and every shopper got 429).
        let regular = Arc::new(tokio::sync::Semaphore::new(0));
        let streaming = Arc::new(tokio::sync::Semaphore::new(1));
        let mut held: Vec<_> = Vec::new();
        drain(&regular, &mut held);

        let resp = app_with_lanes(regular, streaming.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/stream")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let _ = resp.into_body().collect().await;
        assert_eq!(streaming.available_permits(), 1);
    }

    #[tokio::test]
    async fn streaming_lane_sheds_when_its_own_cap_is_reached() {
        let regular = Arc::new(tokio::sync::Semaphore::new(8));
        let streaming = Arc::new(tokio::sync::Semaphore::new(0));
        let mut held: Vec<_> = Vec::new();
        drain(&streaming, &mut held);

        let resp = app_with_lanes(regular, streaming)
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/stream")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn streaming_permit_is_released_only_after_the_body_finishes() {
        let regular = Arc::new(tokio::sync::Semaphore::new(8));
        let streaming = Arc::new(tokio::sync::Semaphore::new(1));
        let resp = app_with_lanes(regular, streaming.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/stream")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        // Headers are out but the body is not consumed yet: the permit must
        // still be held — releasing here would let unlimited streams in.
        assert_eq!(streaming.available_permits(), 0);
        let _ = resp.into_body().collect().await;
        // Body consumed and dropped → exactly one permit returned.
        assert_eq!(streaming.available_permits(), 1);
    }

    #[tokio::test]
    async fn streaming_permit_is_released_when_the_body_is_dropped() {
        // Client disconnect = response body dropped without polling to end.
        let regular = Arc::new(tokio::sync::Semaphore::new(8));
        let streaming = Arc::new(tokio::sync::Semaphore::new(1));
        let resp = app_with_lanes(regular, streaming.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/stream")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(streaming.available_permits(), 0);
        drop(resp); // disconnect
        assert_eq!(streaming.available_permits(), 1);
    }

    #[test]
    fn streaming_path_detection_is_precise() {
        assert!(is_streaming_path("/api/v1/admin/stream"));
        assert!(is_streaming_path("/api/v1/realtime/ws"));
        assert!(is_streaming_path("/api/v1/payments/abc-123/stream"));
        // Short payment endpoints are NOT streaming — they must stay on the
        // regular lane so a burst of payment checks can still be shed.
        assert!(!is_streaming_path("/api/v1/payments/abc-123"));
        assert!(!is_streaming_path("/api/v1/payments"));
        assert!(!is_streaming_path("/api/v1/products"));
        assert!(!is_streaming_path("/api/v1/admin/stream/replay"));
    }
}
