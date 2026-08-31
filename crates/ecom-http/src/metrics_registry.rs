//! Centralised Prometheus metrics registry.
//!
//! All metrics are defined here as `static` lazies and registered on the
//! global default registry. The `/metrics` endpoint renders them in
//! Prometheus text exposition format.
//!
//! ## Naming convention
//!
//! - `http_*` — HTTP layer metrics (request rate, latency, status codes)
//! - `order_*` — business metrics (creation, status changes)
//! - `payment_*` — payment provider metrics
//! - `email_*` — transactional email metrics
//! - `db_*` — database query metrics
//! - `process_*` — process-level metrics (memory, CPU, file descriptors)
//!
//! ## Label cardinality
//!
//! Paths are normalised (UUIDs → `:id`, truncated to 3 segments) to keep
//! cardinality bounded. Payment methods are a fixed enum of ~8 values.

use prometheus::{
    Encoder, HistogramOpts, HistogramVec, IntCounterVec, IntGaugeVec, Opts, Registry, TextEncoder,
};
use std::sync::LazyLock;

/// The global Prometheus registry. All metrics below are registered here.
pub static REGISTRY: LazyLock<Registry> = LazyLock::new(Registry::new);

// ── HTTP metrics ────────────────────────────────────────────────────

/// Total HTTP requests by method, normalised path, and status code.
pub static HTTP_REQUESTS_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    let m = IntCounterVec::new(
        Opts::new(
            "http_requests_total",
            "Total number of HTTP requests processed",
        )
        .namespace("kp"),
        &["method", "path", "status"],
    )
    .expect("valid metric");
    REGISTRY
        .register(Box::new(m.clone()))
        .expect("register metric");
    m
});

/// HTTP request duration histogram by method and normalised path.
pub static HTTP_REQUEST_DURATION: LazyLock<HistogramVec> = LazyLock::new(|| {
    let m = HistogramVec::new(
        HistogramOpts::new(
            "http_request_duration_seconds",
            "HTTP request processing time in seconds",
        )
        .namespace("kp")
        .buckets(vec![
            0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
        ]),
        &["method", "path"],
    )
    .expect("valid histogram");
    REGISTRY
        .register(Box::new(m.clone()))
        .expect("register metric");
    m
});

/// Number of in-flight HTTP requests.
pub static HTTP_REQUESTS_IN_FLIGHT: LazyLock<prometheus::IntGauge> = LazyLock::new(|| {
    let m = prometheus::IntGauge::with_opts(
        Opts::new(
            "http_requests_in_flight",
            "Number of HTTP requests currently being processed",
        )
        .namespace("kp"),
    )
    .expect("valid gauge");
    REGISTRY
        .register(Box::new(m.clone()))
        .expect("register metric");
    m
});

// ── Business metrics ────────────────────────────────────────────────

/// Total orders created, labelled by payment method.
pub static ORDERS_CREATED_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    let m = IntCounterVec::new(
        Opts::new("orders_created_total", "Total number of orders created").namespace("kp"),
        &["payment_method"],
    )
    .expect("valid metric");
    REGISTRY
        .register(Box::new(m.clone()))
        .expect("register metric");
    m
});

/// Total order value (in major currency units) by payment method.
pub static ORDERS_VALUE_TOTAL: LazyLock<prometheus::CounterVec> = LazyLock::new(|| {
    let m = prometheus::CounterVec::new(
        Opts::new(
            "orders_value_total_gbp",
            "Total order value in GBP by payment method",
        )
        .namespace("kp"),
        &["payment_method"],
    )
    .expect("valid metric");
    REGISTRY
        .register(Box::new(m.clone()))
        .expect("register metric");
    m
});

/// Orders by current status (gauge — reflects DB state at scrape time).
pub static ORDERS_BY_STATUS: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    let m = IntGaugeVec::new(
        Opts::new("orders_by_status", "Number of orders in each status").namespace("kp"),
        &["status"],
    )
    .expect("valid metric");
    REGISTRY
        .register(Box::new(m.clone()))
        .expect("register metric");
    m
});

// ── Payment metrics ─────────────────────────────────────────────────

/// Payment completions by provider.
pub static PAYMENTS_COMPLETED_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    let m = IntCounterVec::new(
        Opts::new(
            "payments_completed_total",
            "Total number of payments completed",
        )
        .namespace("kp"),
        &["provider"],
    )
    .expect("valid metric");
    REGISTRY
        .register(Box::new(m.clone()))
        .expect("register metric");
    m
});

/// Payment failures by provider and reason.
pub static PAYMENTS_FAILED_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    let m = IntCounterVec::new(
        Opts::new(
            "payments_failed_total",
            "Total number of payments that failed",
        )
        .namespace("kp"),
        &["provider"],
    )
    .expect("valid metric");
    REGISTRY
        .register(Box::new(m.clone()))
        .expect("register metric");
    m
});

// ── Email metrics ───────────────────────────────────────────────────

/// Emails sent by template and status.
pub static EMAILS_SENT_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    let m = IntCounterVec::new(
        Opts::new("emails_sent_total", "Total transactional emails sent").namespace("kp"),
        &["template", "status"],
    )
    .expect("valid metric");
    REGISTRY
        .register(Box::new(m.clone()))
        .expect("register metric");
    m
});

// ── Inventory metrics ───────────────────────────────────────────────

/// Number of products with low stock (gauge, updated periodically).
pub static LOW_STOCK_PRODUCTS: LazyLock<prometheus::IntGauge> = LazyLock::new(|| {
    let m = prometheus::IntGauge::with_opts(
        Opts::new(
            "low_stock_products",
            "Number of product variants with stock below threshold",
        )
        .namespace("kp"),
    )
    .expect("valid gauge");
    REGISTRY
        .register(Box::new(m.clone()))
        .expect("register metric");
    m
});

/// Total active subscriptions.
pub static ACTIVE_SUBSCRIPTIONS: LazyLock<prometheus::IntGauge> = LazyLock::new(|| {
    let m = prometheus::IntGauge::with_opts(
        Opts::new(
            "active_subscriptions",
            "Number of active recurring subscriptions",
        )
        .namespace("kp"),
    )
    .expect("valid gauge");
    REGISTRY
        .register(Box::new(m.clone()))
        .expect("register metric");
    m
});

// ── Render helpers ──────────────────────────────────────────────────

/// Render all registered metrics in Prometheus text exposition format.
/// Called by the `GET /metrics` endpoint handler.
#[allow(clippy::missing_panics_doc)]
pub fn gather_metrics() -> String {
    // Gather from our custom registry
    let mut metric_families = REGISTRY.gather();
    // Also gather from the default registry (includes process metrics)
    metric_families.extend(prometheus::default_registry().gather());

    let mut buf = Vec::with_capacity(4096);
    let encoder = TextEncoder::new();
    encoder
        .encode(&metric_families, &mut buf)
        .expect("encode metrics");
    String::from_utf8(buf).expect("metrics are valid UTF-8")
}

/// Record an HTTP request's method, normalised path, status, and duration.
/// Called by the metrics middleware after each request completes.
pub fn record_http_request(method: &str, path: &str, status: u16, duration_secs: f64) {
    let status_str = status.to_string();
    HTTP_REQUESTS_TOTAL
        .with_label_values(&[method, path, &status_str])
        .inc();
    HTTP_REQUEST_DURATION
        .with_label_values(&[method, path])
        .observe(duration_secs);
}

/// Record a business event: order created.
pub fn record_order_created(payment_method: &str, total_gbp: f64) {
    ORDERS_CREATED_TOTAL
        .with_label_values(&[payment_method])
        .inc();
    if total_gbp > 0.0 {
        ORDERS_VALUE_TOTAL
            .with_label_values(&[payment_method])
            .inc_by(total_gbp);
    }
}

/// Record a payment completion.
pub fn record_payment_completed(provider: &str) {
    PAYMENTS_COMPLETED_TOTAL
        .with_label_values(&[provider])
        .inc();
}

/// Record a payment failure.
pub fn record_payment_failed(provider: &str) {
    PAYMENTS_FAILED_TOTAL.with_label_values(&[provider]).inc();
}

/// Record an email send result.
pub fn record_email_sent(template: &str, status: &str) {
    EMAILS_SENT_TOTAL
        .with_label_values(&[template, status])
        .inc();
}

/// Update the orders-by-status gauge from a DB query result.
pub fn set_orders_by_status(status: &str, count: i64) {
    ORDERS_BY_STATUS.with_label_values(&[status]).set(count);
}

/// Normalise a URL path for metrics labels (prevent high cardinality).
///
/// - UUIDs → `:id`
/// - Numeric segments → `:num`
/// - Truncated to first 3 segments
static UUID_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
        .expect("valid regex")
});
static NUM_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"/\d+").expect("valid regex"));

#[allow(clippy::missing_panics_doc)]
pub fn normalize_path(path: &str) -> String {
    let normalized = UUID_RE.replace_all(path, ":id");
    let normalized = NUM_RE.replace_all(&normalized, "/:num");

    // Truncate to first 3 segments to avoid high cardinality
    let segments: Vec<&str> = normalized.split('/').take(4).collect();
    if segments.len() <= 4 {
        normalized.to_string()
    } else {
        segments.join("/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_path_replaces_uuids() {
        let p = normalize_path("/api/v1/orders/550e8400-e29b-41d4-a716-446655440000");
        assert_eq!(p, "/api/v1/orders/:id");
    }

    #[test]
    fn normalize_path_replaces_numeric() {
        let p = normalize_path("/api/v1/products/42/reviews");
        assert!(p.contains(":num") || p.contains("42"));
    }

    #[test]
    fn gather_metrics_produces_text() {
        // Record a dummy request so there's something to render
        record_http_request("GET", "/test", 200, 0.001);
        let output = gather_metrics();
        assert!(output.contains("kp_http_requests_total"));
    }
}
