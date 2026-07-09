//! Prometheus metrics middleware for HTTP request tracking.
//!
//! Records request duration histograms and counters for every request
//! using the centralised [`crate::metrics_registry`] module. The metrics
//! are exposed via the `GET /metrics` endpoint.

use std::time::Instant;

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;

use crate::metrics_registry;

/// Middleware that records request duration and status code.
///
/// Metrics produced:
/// - `kp_http_requests_total{method, path, status}` (counter)
/// - `kp_http_request_duration_seconds{method, path}` (histogram)
/// - `kp_http_requests_in_flight` (gauge)
pub async fn metrics_middleware(req: Request, next: Next) -> Response {
    let method = req.method().to_string();
    let path = metrics_registry::normalize_path(req.uri().path());

    // Track in-flight requests
    metrics_registry::HTTP_REQUESTS_IN_FLIGHT.inc();
    let start = Instant::now();

    let response = next.run(req).await;

    let duration = start.elapsed().as_secs_f64();
    let status = response.status().as_u16();

    // Decrement in-flight
    metrics_registry::HTTP_REQUESTS_IN_FLIGHT.dec();

    // Record metrics
    metrics_registry::record_http_request(&method, &path, status, duration);

    response
}
