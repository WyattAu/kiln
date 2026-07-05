//! Request correlation ID middleware.
//!
//! Every incoming HTTP request gets a unique correlation ID that is:
//! - Extracted from the `X-Request-ID` header (if provided by a load balancer)
//! - Generated as a UUID if not provided
//! - Stored in request extensions for downstream handlers
//! - Added as a tracing span field (appears in all log lines for that request)
//! - Returned in the `X-Request-ID` response header

use axum::extract::Request;
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::Response;
use tracing::Instrument;
use uuid::Uuid;

/// Header name for the correlation ID.
pub const CORRELATION_ID_HEADER: &str = "x-request-id";

/// Extractor that provides the correlation ID from request extensions.
#[derive(Debug, Clone)]
pub struct CorrelationId(pub String);

impl CorrelationId {
    /// Generate a new random correlation ID.
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4().to_string())
    }
}

impl Default for CorrelationId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for CorrelationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Middleware that attaches a correlation ID to every request.
///
/// This should be added early in the middleware chain, before any
/// route handlers, so that all downstream tracing includes the ID.
pub async fn correlation_id_middleware(mut req: Request, next: Next) -> Response {
    // Extract or generate correlation ID
    let id: String = req
        .headers()
        .get(CORRELATION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map_or_else(|| Uuid::new_v4().to_string(), str::to_string);

    // Store in request extensions for downstream handlers
    req.extensions_mut().insert(CorrelationId(id.clone()));

    // Create a tracing span with the correlation ID
    let span = tracing::info_span!("request", correlation_id = %id);

    // Process the request within the span
    let mut response = next.run(req).instrument(span).await;

    // Add correlation ID to response headers
    if let Ok(value) = id.parse() {
        response.headers_mut().insert(CORRELATION_ID_HEADER, value);
    }

    response
}

/// Extract the correlation ID from request headers, if present.
/// Useful for passing to external API calls as a metadata field.
#[must_use]
pub fn extract_correlation_id(headers: &HeaderMap) -> Option<String> {
    headers
        .get(CORRELATION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}
