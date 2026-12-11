//! # ecom-http
//!
//! HTTP transport layer for the e-commerce platform.
//!
//! Contains all route handlers, middleware, state, and configuration.
//! This crate is the sole HTTP layer — the brand binary wires concrete
//! repository implementations and infrastructure, then serves the router.
//!
//! ## Module Layout
//!
//! | Module | Purpose |
//! |--------|---------|
//! | [`config`] | Environment-based configuration (`clap` derive) |
//! | [`state`] | `AppState` — shared state with repos, wallet, email, cache |
//! | [`routes`] | All Axum route handlers (public + admin) |
//! | [`middleware`] | Auth, CSRF, rate limiting, security headers, logging |
//! | [`cache`] | Redis-backed or in-memory cache layer |
//! | [`storage`] | Product image storage seam (disk / blobkit) |
//! | [`exchange_rates`] | Fiat exchange rate fetching |

#![allow(missing_docs)]

pub mod adapters;
pub mod admin_feed;
pub mod agent_catalog;
pub mod agent_checkout;
pub mod cache;

/// jemalloc global allocator (feature `jemalloc`).
///
/// Declared here so brand binaries opt in with a feature flag instead of
/// duplicating allocator code: enabling `ecom-http/jemalloc` installs the
/// allocator process-wide (a program may declare `#[global_allocator]`
/// exactly once, and this module is only compiled when the feature is
/// on). A/B against the system allocator with
/// `scripts/bench-baseline.sh` + RSS before adopting — the win is
/// workload-dependent (churn-heavy servers gain most).
#[cfg(feature = "jemalloc")]
pub mod allocator {
    #[global_allocator]
    static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;
}

pub mod circuit_breaker;
pub mod composition;
pub mod config;
pub mod dtos;
pub mod exchange_rates;
pub mod http_client;
pub mod invoice;
pub mod metrics_registry;
pub mod middleware;
pub mod openapi;
pub mod payment_guard;
pub mod ports;
pub mod realtime_bridge;
pub mod retry;
pub mod routes;
pub mod services;
pub mod state;
pub mod storage;
pub mod telemetry;
