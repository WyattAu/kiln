use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::http::{Request, Response};
use tower::{Layer, Service};
use tracing::info;
use uuid::Uuid;

/// Tower layer that logs request start/end with a correlation ID.
#[derive(Clone, Debug)]
pub struct RequestLoggingLayer;

impl<S> Layer<S> for RequestLoggingLayer {
    type Service = RequestLoggingService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RequestLoggingService { inner }
    }
}

/// Tower service that generates a correlation ID, logs request lifecycle, and
/// attaches the ID to the response header.
#[derive(Clone, Debug)]
pub struct RequestLoggingService<S> {
    inner: S,
}

impl<S> Service<Request<Body>> for RequestLoggingService<S>
where
    S: Service<Request<Body>, Response = Response<Body>> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response<Body>;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<Body>) -> Self::Future {
        let correlation_id = Uuid::new_v4().to_string();
        let method = req.method().clone();
        let path = req.uri().path().to_owned();
        let cid = correlation_id.clone();

        info!(method = %method, path = %path, correlation_id = %cid, "request started");

        let mut inner = self.inner.clone();
        Box::pin(async move {
            let start = std::time::Instant::now();
            let mut response: Response<Body> = inner.call(req).await?;
            let latency_ms = start.elapsed().as_millis();

            response.headers_mut().insert(
                "x-request-id",
                correlation_id.parse().expect("valid header value"),
            );

            let status = response.status().as_u16();
            #[allow(clippy::cast_possible_truncation)]
            let latency_micros: u64 = start.elapsed().as_micros() as u64;

            crate::routes::metrics::METRICS
                .requests_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            crate::routes::metrics::METRICS
                .response_time_sum_us
                .fetch_add(latency_micros, std::sync::atomic::Ordering::Relaxed);
            if status >= 400 {
                crate::routes::metrics::METRICS
                    .errors_total
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }

            info!(
                status,
                latency_ms,
                correlation_id = %cid,
                "request finished"
            );

            Ok(response)
        })
    }
}
