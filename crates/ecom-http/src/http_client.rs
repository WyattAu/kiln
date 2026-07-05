//! Shared HTTP client with timeout configuration for all external API calls.
//!
//! Every external API call (`Stripe`, `PayPal`, `GoCardless`, `FENA`,
//! `Etherscan`, `Resend`) must use this client to ensure consistent
//! timeout behavior.
//! Without explicit timeouts, a slow provider response can hang the
//! request handler indefinitely, consuming server threads and causing
//! cascading failures under load.

use std::time::Duration;

/// Build a production-grade `reqwest::Client` with sensible defaults.
///
/// # Panics
///
/// Panics only if the system cannot allocate resources for the client
/// (e.g., no TLS provider). This is a startup-time configuration error,
/// not a runtime error — acceptable to panic during initialization.
#[must_use]
pub fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(3))
        .pool_max_idle_per_host(10)
        .tcp_keepalive(Duration::from_secs(60))
        .tcp_nodelay(true)
        .build()
        .expect("HTTP client configuration must be valid at startup")
}

/// Build an HTTP client with a custom timeout (for slow endpoints).
///
/// # Panics
///
/// Panics only if the system cannot allocate resources for the client
/// (e.g., no TLS provider). This is a startup-time configuration error.
#[must_use]
pub fn build_http_client_with_timeout(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .connect_timeout(Duration::from_secs(3))
        .pool_max_idle_per_host(5)
        .tcp_keepalive(Duration::from_secs(60))
        .tcp_nodelay(true)
        .build()
        .expect("HTTP client configuration must be valid at startup")
}
