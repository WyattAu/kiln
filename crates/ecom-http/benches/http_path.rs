//! Criterion benches for the ecom-http request path (MS-2/MS-5).
//!
//! Measured paths: the per-request middleware stack (security headers,
//! correlation id, rate limiting), the in-memory cache layer, and
//! correlation-id handling. Fixtures are built once outside the measured
//! loop; no network, no DB.

use std::cell::Cell;
use std::hint::black_box;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Request};
use axum::routing::get;
use axum::{Json, Router};
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use ecom_http::cache::CacheLayer;
use ecom_http::middleware::correlation_id::{
    CorrelationId, correlation_id_middleware, extract_correlation_id,
};
use ecom_http::middleware::rate_limit::{RateLimitLayer, RateLimiter};
use ecom_http::middleware::security::SecurityHeadersLayer;
use serde_json::json;
use tokio::runtime::Runtime;
use tower::ServiceExt;

/// Deterministic client-IP pool: high cardinality keeps the limiter on
/// the allow path without unbounded per-key window growth.
const IP_POOL: usize = 100_000;

async fn ping() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

#[derive(Clone, Copy)]
enum Stack {
    Security,
    SecurityCorrelation,
    Full,
}

impl Stack {
    const fn label(self) -> &'static str {
        match self {
            Self::Security => "security",
            Self::SecurityCorrelation => "security+correlation",
            Self::Full => "security+correlation+rate_limit",
        }
    }

    fn router(self) -> Router {
        let mut router = Router::new().route("/api/v1/ping", get(ping));
        router = router.layer(SecurityHeadersLayer);
        if matches!(self, Self::SecurityCorrelation | Self::Full) {
            router = router.layer(axum::middleware::from_fn(correlation_id_middleware));
        }
        if matches!(self, Self::Full) {
            router = router.layer(RateLimitLayer::new(RateLimiter::new(
                1_000_000,
                Duration::from_mins(1),
            )));
        }
        router
    }
}

/// Deterministic, valid, distinct client IP per index.
fn request(ip_index: usize) -> Request<Body> {
    let ip = format!(
        "10.{}.{}.{}",
        (ip_index >> 16) & 0xff,
        (ip_index >> 8) & 0xff,
        ip_index & 0xff
    );
    Request::builder()
        .method("GET")
        .uri("/api/v1/ping")
        .header("x-forwarded-for", ip)
        .body(Body::empty())
        .expect("request fixture")
}

/// Cost of one request through the middleware stack. Router and request
/// construction happen in the batch setup, outside the measured routine.
fn middleware_stack(c: &mut Criterion) {
    let rt = Runtime::new().expect("runtime");
    let mut group = c.benchmark_group("middleware_stack");
    for stack in [Stack::Security, Stack::SecurityCorrelation, Stack::Full] {
        let router = stack.router();
        let next_ip = Cell::new(0_usize);
        group.bench_function(stack.label(), |b| {
            b.iter_batched(
                || {
                    let ip_index = next_ip.get();
                    next_ip.set((ip_index + 1) % IP_POOL);
                    (router.clone(), request(ip_index))
                },
                |(router, request)| {
                    black_box(rt.block_on(async move {
                        router.oneshot(request).await.expect("infallible")
                    }))
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

/// In-memory cache layer: hit path at two payload sizes plus the
/// serializing write path.
fn cache_memory(c: &mut Criterion) {
    let rt = Runtime::new().expect("runtime");
    let cache = rt.block_on(CacheLayer::new(None));
    let small = "x".repeat(64);
    let large = "x".repeat(4 * 1024);
    rt.block_on(async {
        cache.set("small", &small, Duration::from_hours(1)).await;
        cache.set("large", &large, Duration::from_hours(1)).await;
    });

    let mut group = c.benchmark_group("cache_memory");
    group.bench_function("get_64b", |b| {
        b.iter(|| rt.block_on(async { black_box(cache.get::<String>(black_box("small")).await) }));
    });
    group.bench_function("get_4k", |b| {
        b.iter(|| rt.block_on(async { black_box(cache.get::<String>(black_box("large")).await) }));
    });
    group.bench_function("set_4k", |b| {
        b.iter(|| rt.block_on(async { cache.set("large", &large, Duration::from_hours(1)).await }));
    });
    group.finish();
}

/// Header extraction vs UUID generation on the correlation-id path.
fn correlation_id(c: &mut Criterion) {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-request-id",
        "0f8fad5b-d9cb-469f-a165-70867728950e"
            .parse()
            .expect("header value"),
    );
    let mut group = c.benchmark_group("correlation_id");
    group.bench_function("extract_header", |b| {
        b.iter(|| black_box(extract_correlation_id(black_box(&headers))));
    });
    group.bench_function("generate_uuid", |b| {
        b.iter(|| black_box(CorrelationId::new()));
    });
    group.finish();
}

criterion_group!(benches, middleware_stack, cache_memory, correlation_id);
criterion_main!(benches);
