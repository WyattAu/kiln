//! KC-4: tenant suspension guard (tenant-billing design §3).
//!
//! Polls the control plane for this brand's tenant status and, when the
//! status is `suspended`, rejects storefront *mutations* (POST/PATCH/
//! PUT/DELETE) with 503 while keeping GET/HEAD (read-only storefront).
//!
//! Safety directions:
//! - control plane unreachable -> keep the last known state (fail-open:
//!   an outage never blocks revenue; a confirmed suspension eventually
//!   applies on the next successful poll)
//! - unknown domain / no tenant row -> active
//! - `suspended` is the only state that flips the guard; trial/active
//!   do not.
//!
//! Optional by configuration: without a `CONTROL_PLANE_URL` the layer
//! is inert, so single-brand/self-hosted deployments are unaffected.
//!
//! Wiring (composition root):
//! ```ignore
//! let suspension = ecom_http::middleware::suspension::TenantSuspension::spawn(
//!     ecom_http::middleware::suspension::SuspensionConfig {
//!         control_plane_url: config.control_plane_url.clone(),
//!         brand_domain: config.public_base_url_host(),
//!         interval: std::time::Duration::from_secs(300),
//!     })?;
//! let app = Router::new()
//!     ...
//!     .layer(axum::middleware::from_fn_with_state(
//!         suspension.clone(),
//!         ecom_http::middleware::suspension::suspension_guard,
//!     ));
//! ```

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use serde::Deserialize;

/// Shared guard state: one per process, refreshed by a background task.
#[derive(Clone)]
pub struct TenantSuspension {
    suspended: Arc<AtomicBool>,
}

impl TenantSuspension {
    #[must_use]
    pub fn new() -> Self {
        Self {
            suspended: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Spawn the background poller against `config` and return the
    /// guard state for the middleware layer. Polls immediately, then
    /// every `config.interval`.
    ///
    /// # Errors
    ///
    /// Propagates tokio spawn failures (only when no runtime exists).
    pub fn spawn(config: SuspensionConfig) -> anyhow::Result<Self> {
        let suspended = Arc::new(AtomicBool::new(false));
        let task_state = suspended.clone();
        tokio::spawn(async move {
            let mut last_ok_state = false;
            loop {
                match fetch_status(&config).await {
                    Ok(status) => {
                        last_ok_state = status;
                        task_state.store(status, Ordering::Relaxed);
                    }
                    Err(e) => {
                        // Network/control-plane failure: keep serving
                        // with the last known state; never block
                        // revenue on an outage.
                        tracing::warn!(
                            error = %e,
                            "suspension poll failed; keeping last known state"
                        );
                        task_state.store(last_ok_state, Ordering::Relaxed);
                    }
                }
                tokio::time::sleep(config.interval).await;
            }
        });
        Ok(Self { suspended })
    }

    #[must_use]
    pub fn is_suspended(&self) -> bool {
        self.suspended.load(Ordering::Relaxed)
    }
}

impl Default for TenantSuspension {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub struct SuspensionConfig {
    /// Control-plane base URL, e.g. `https://control.example`.
    pub control_plane_url: String,
    /// This brand's registered domain (the control plane looks the
    /// tenant up by it).
    pub brand_domain: String,
    pub interval: Duration,
}

#[derive(Debug, Deserialize)]
struct StatusResponse {
    status: String,
}

async fn fetch_status(config: &SuspensionConfig) -> anyhow::Result<bool> {
    let http = reqwest::Client::new();
    let url = format!(
        "{}/status?domain={}",
        config.control_plane_url.trim_end_matches('/'),
        config.brand_domain
    );
    let resp = http.get(&url).send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("control plane returned {}", resp.status());
    }
    let body: StatusResponse = resp.json().await?;
    Ok(body.status == "suspended")
}

/// The guard: reject storefront mutations while suspended.
pub async fn suspension_guard(
    State(suspension): State<TenantSuspension>,
    req: Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::Method;

    if suspension.is_suspended()
        && !matches!(
            req.method(),
            &Method::GET | &Method::HEAD | &Method::OPTIONS
        )
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "This storefront is temporarily not accepting orders.",
        )
            .into_response();
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::routing::{get, post};
    use tower::ServiceExt;

    fn test_router(suspended: bool) -> Router {
        let state = TenantSuspension {
            suspended: Arc::new(AtomicBool::new(suspended)),
        };
        Router::new()
            .route("/checkout", post(|| async { "ordered" }))
            .route("/catalog", get(|| async { "catalog" }))
            .layer(axum::middleware::from_fn_with_state(
                state,
                suspension_guard,
            ))
    }

    #[tokio::test]
    async fn suspended_blocks_mutations_but_reads_pass() {
        let app = test_router(true);
        let post = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/checkout")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post.status(), StatusCode::SERVICE_UNAVAILABLE);
        let get = app
            .oneshot(
                Request::builder()
                    .uri("/catalog")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn active_allows_mutations() {
        let app = test_router(false);
        let post = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/checkout")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post.status(), StatusCode::OK);
    }
}
