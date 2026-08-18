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
//! | [`exchange_rates`] | Fiat exchange rate fetching |

#![allow(missing_docs)]

pub mod adapters;
pub mod cache;
pub mod circuit_breaker;
pub mod config;
pub mod dtos;
pub mod exchange_rates;
pub mod http_client;
pub mod invoice;
pub mod metrics_registry;
pub mod middleware;
pub mod payment_guard;
pub mod ports;
pub mod referral;
pub mod retry;
pub mod routes;
pub mod services;
pub mod state;
pub mod telemetry;
