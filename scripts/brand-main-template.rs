//! Photonix — brand binary (composition root).
//!
//! Wires the ecom-engine crates and serves the HTTP router.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum_stack::cors::cors_restrictive;
use tower_http::compression::CompressionLayer;
use tower_http::normalize_path::NormalizePathLayer;

use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

use ecom_http::config::Config;
use ecom_http::middleware;
use ecom_http::middleware::rate_limit::{RateLimitLayer, RateLimiter};
use ecom_http::routes;
use ecom_http::state::AppState;

fn init_tracing(config: &Config) -> Option<otelkit::TelemetryGuard> {
    let config = otelkit::TelemetryConfig::default()
        .service_name("photonix-server")
        .service_version(env!("CARGO_PKG_VERSION"))
        .log_level(&config.rust_log);

    match otelkit::init(config) {
        Ok(guard) => Some(guard),
        Err(e) => {
            eprintln!("Failed to initialise otelkit: {e}");
            None
        }
    }
}

#[tokio::main]
#[allow(clippy::too_many_lines)]
async fn main() -> anyhow::Result<()> {
    let config = Config::parse();

    let _guard = init_tracing(&config);

    // Database
    let pool = ecom_db::create_pool(&config.database_url).await?;
    ecom_db::run_migrations(&pool).await?;
    ecom_db::apply_schema_patches(&pool).await;
    tracing::info!("Database connected and migrations applied");

    // Application state with port trait objects
    let mut state = AppState::new(pool.clone(), config.clone()).await;

    // HD Wallet (optional)
    if !config.wallet_mnemonic.is_empty() {
        if let Ok(wallet) = ecom_wallet::HdWallet::from_mnemonic(&config.wallet_mnemonic) {
            state = state.with_wallet(wallet);
            tracing::info!("HD wallet initialized");
        }
    }

    // Email (optional)
    if let Ok(client) = ecom_email::EmailClient::from_env() {
        let queue = ecom_worker::EmailQueue::new(client.clone());
        let sender = queue.sender();
        let ns =
            ecom_worker::NotificationService::new(sender.clone(), config.public_base_url.clone());
        state = state
            .with_email(client)
            .with_email_sender(sender)
            .with_notifications(ns);
        tokio::spawn(async move { queue.run().await });
        tracing::info!("Email client initialized");
    }

    // Background workers
    spawn_workers(&pool, &config, &state);

    // Rate limiter
    let limiter = RateLimiter::default_limiter();
    {
        let l = limiter.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(300));
            loop {
                interval.tick().await;
                l.cleanup();
            }
        });
    }

    // KC-4 tenant suspension guard: active when CONTROL_PLANE_URL is
    // set (hosted tenants); inert Default instance otherwise. While
    // suspended, storefront mutations get 503 and GETs pass; control-
    // plane outages keep the last known state (fail-open).
    let suspension = match std::env::var("CONTROL_PLANE_URL") {
        Ok(url) if !url.trim().is_empty() => {
            let host = config
                .public_base_url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .split('/')
                .next()
                .unwrap_or("localhost")
                .to_string();
            ecom_http::middleware::suspension::TenantSuspension::spawn(
                ecom_http::middleware::suspension::SuspensionConfig {
                    control_plane_url: url,
                    brand_domain: host,
                    interval: std::time::Duration::from_secs(300),
                },
            )?
        }
        _ => ecom_http::middleware::suspension::TenantSuspension::default(),
    };

    // Health check routes
    let health_registry = healthkit::HealthRegistry::new();

    // HTTP server
    let app = Router::new()
        .merge(routes::routes())
        .merge(axum_stack::health::health_routes(health_registry))
        .layer(axum::middleware::from_fn_with_state(
            suspension.clone(),
            ecom_http::middleware::suspension::suspension_guard,
        ))
        .layer(RateLimitLayer::new(limiter))
        .layer(middleware::logging::RequestLoggingLayer)
        .layer(middleware::security::SecurityHeadersLayer)
        .layer(axum::middleware::from_fn(middleware::csrf::csrf_guard))
        .layer(DefaultBodyLimit::max(50 * 1024 * 1024))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            Duration::from_secs(30),
        ))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .layer(axum_stack::request_id::request_id_layer().0)
        .layer({
            let origins: Vec<&str> = config.cors_origins.split(',').map(str::trim).collect();
            cors_restrictive(&origins, true)
        })
        .layer(NormalizePathLayer::trim_trailing_slash())
        .with_state(state);

    let addr = SocketAddr::from(([0, 0, 0, 0], config.port));
    tracing::info!("photonix-server listening on {addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(axum_stack::shutdown_signal())
        .await?;
    Ok(())
}

fn spawn_workers(pool: &sqlx::PgPool, config: &Config, state: &AppState) {
    // Payment poller
    let p = ecom_worker::PaymentPoller::new(pool.clone(), Default::default());
    tokio::spawn(async move {
        let _ = p.run().await;
    });

    // Data retention
    let r = ecom_worker::DataRetentionWorker::new(pool.clone(), Default::default());
    tokio::spawn(async move {
        let _ = r.run().await;
    });

    // Subscription worker
    let s = ecom_worker::SubscriptionWorker::new(pool.clone(), Default::default());
    tokio::spawn(async move {
        let _ = s.run().await;
    });

    // Abandoned cart
    let ac = ecom_worker::AbandonedCartWorker::new(
        pool.clone(),
        Default::default(),
        config.public_base_url.clone(),
    );
    tokio::spawn(async move {
        let _ = ac.run().await;
    });
}
