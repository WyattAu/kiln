use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Metrics {
    pub requests_total: AtomicU64,
    pub errors_total: AtomicU64,
    pub response_time_sum_us: AtomicU64,
}

pub static METRICS: LazyLock<Metrics> = LazyLock::new(|| Metrics {
    requests_total: AtomicU64::new(0),
    errors_total: AtomicU64::new(0),
    response_time_sum_us: AtomicU64::new(0),
});

pub async fn metrics_endpoint() -> Response {
    let requests = METRICS.requests_total.load(Ordering::Relaxed);
    let errors = METRICS.errors_total.load(Ordering::Relaxed);
    let response_time_sum = METRICS.response_time_sum_us.load(Ordering::Relaxed);

    let avg_response_us = if requests > 0 {
        response_time_sum / requests
    } else {
        0
    };

    let body = format!(
        "# HELP kp_http_requests_total Total HTTP requests handled\n\
         # TYPE kp_http_requests_total counter\n\
         kp_http_requests_total {requests}\n\n\
         # HELP kp_http_errors_total Total HTTP error responses\n\
         # TYPE kp_http_errors_total counter\n\
         kp_http_errors_total {errors}\n\n\
         # HELP kp_http_response_time_sum_us Sum of response times in microseconds\n\
         # TYPE kp_http_response_time_sum_us counter\n\
         kp_http_response_time_sum_us {response_time_sum}\n\n\
         # HELP kp_http_response_time_avg_us Average response time in microseconds\n\
         # TYPE kp_http_response_time_avg_us gauge\n\
         kp_http_response_time_avg_us {avg_response_us}\n",
    );

    (
        StatusCode::OK,
        [("content-type", "text/plain; version=0.0.4; charset=utf-8")],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header::CONTENT_TYPE;

    fn reset_metrics() {
        METRICS.requests_total.store(0, Ordering::Relaxed);
        METRICS.errors_total.store(0, Ordering::Relaxed);
        METRICS.response_time_sum_us.store(0, Ordering::Relaxed);
    }

    #[test]
    fn metrics_initializes_to_zeros() {
        reset_metrics();
        assert_eq!(METRICS.requests_total.load(Ordering::Relaxed), 0);
        assert_eq!(METRICS.errors_total.load(Ordering::Relaxed), 0);
        assert_eq!(METRICS.response_time_sum_us.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn metrics_endpoint_returns_200() {
        reset_metrics();
        let resp = metrics_endpoint().await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn metrics_endpoint_content_type_is_text_plain() {
        reset_metrics();
        let resp = metrics_endpoint().await;
        let ct = resp.headers().get(CONTENT_TYPE).unwrap().to_str().unwrap();
        assert!(ct.starts_with("text/plain"));
    }

    #[tokio::test]
    async fn metrics_endpoint_body_contains_metric_names() {
        reset_metrics();
        let resp = metrics_endpoint().await;
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        for name in [
            "kp_http_requests_total",
            "kp_http_errors_total",
            "kp_http_response_time_sum_us",
            "kp_http_response_time_avg_us",
        ] {
            assert!(text.contains(name), "missing metric: {name}");
        }
    }

    #[tokio::test]
    async fn metrics_endpoint_reflects_incremented_counters() {
        reset_metrics();
        METRICS.requests_total.store(42, Ordering::Relaxed);
        METRICS.errors_total.store(7, Ordering::Relaxed);
        METRICS.response_time_sum_us.store(1000, Ordering::Relaxed);

        let resp = metrics_endpoint().await;
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("kp_http_requests_total 42"));
        assert!(text.contains("kp_http_errors_total 7"));
        assert!(text.contains("kp_http_response_time_sum_us 1000"));
    }

    #[tokio::test]
    async fn average_response_time_when_requests_positive() {
        reset_metrics();
        METRICS.requests_total.store(10, Ordering::Relaxed);
        METRICS.response_time_sum_us.store(5000, Ordering::Relaxed);

        let resp = metrics_endpoint().await;
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("kp_http_response_time_avg_us 500"));
    }

    #[tokio::test]
    async fn average_response_time_when_requests_zero() {
        reset_metrics();
        let resp = metrics_endpoint().await;
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("kp_http_response_time_avg_us 0"));
    }
}
