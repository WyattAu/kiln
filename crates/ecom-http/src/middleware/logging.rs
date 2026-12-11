use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::http::{Request, Response};
use tower::{Layer, Service};
use tracing::info;

use super::correlation_id::CorrelationId;

/// Tower layer that logs request start/end with a correlation ID.
#[derive(Clone, Debug)]
pub struct RequestLoggingLayer;

impl<S> Layer<S> for RequestLoggingLayer {
    type Service = RequestLoggingService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RequestLoggingService { inner }
    }
}

/// Tower service that extracts the correlation ID from request extensions,
/// logs request lifecycle, and attaches the ID to the response header.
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
        let method = req.method().clone();
        let path = req.uri().path().to_owned();

        // Extract the correlation ID set by correlation_id_middleware.
        // Falls back to a generated ID if the middleware hasn't run yet.
        let correlation_id = req
            .extensions()
            .get::<CorrelationId>()
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), |c| c.0.clone());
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
