//! Photonix — brand binary (composition root).
//!
//! Wires the ecom-engine crates and serves the HTTP router. Kept
//! compile-verified against the current engine: `routes(state)`,
//! brand-wide `EmailGlobals`, worker constructors, and the KC-4
//! suspension guard (env-gated) are pre-wired.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use clap::Parser;
use tower_http::compression::CompressionLayer;
use tower_http::normalize_path::NormalizePathLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

use ecom_http::config::Config;
use ecom_http::middleware;
use ecom_http::middleware::rate_limit::{RateLimitLayer, RateLimiter};
use ecom_http::routes;
use ecom_http::state::AppState;

/// Load brand.toml from the configured path; parse and merge env secrets.
/// Falls back to env-var config when the file is missing (hosted runtimes
/// with an unpredictable CWD should bake it in at build time instead).
fn load_brand(config: &Config) -> anyhow::Result<ecom_core::BrandConfig> {
    let toml_content =
        std::fs::read_to_string(&config.brand_toml_path)?;

    let mut bc: ecom_core::BrandConfig =
        toml::from_str(&toml_content).map_err(|e| anyhow::anyhow!("parse brand.toml: {e}"))?;

    // Secrets are never stored in TOML; merge from env-var config.
    bc.server.database_url.clone_from(&config.database_url);
    bc.server.jwt_secret.clone_from(&config.jwt_secret);
    bc.server.redis_url.clone_from(&config.redis_url);
    bc.server.wallet_mnemonic.clone_from(&config.wallet_mnemonic);
    bc.server.sentry_dsn.clone_from(&config.sentry_dsn);
    bc.server.admin_email.clone_from(&config.admin_email);
    bc.server.gocardless_token.clone_from(&config.gocardless_access_token);
    bc.server
        .gocardless_webhook_secret
        .clone_from(&config.gocardless_webhook_secret);
    bc.server
        .gocardless_creditor_id
        .clone_from(&config.gocardless_creditor_id);
    bc.server
        .fena_webhook_secret
        .clone_from(&config.fena_webhook_secret);
    bc.payments
        .etherscan_api_key
        .clone_from(&config.etherscan_api_key);
    bc.email.from_email.clone_from(&config.admin_email);

    Ok(bc)
}

fn init_tracing(config: &Config) -> Option<otelkit::TelemetryGuard> {
    let rust_log = config.rust_log.clone();
    let telemetry = otelkit::TelemetryConfig::default()
        .service_name("photonix-server")
        .service_version(env!("CARGO_PKG_VERSION"))
        .log_level(&rust_log);

    match otelkit::init(telemetry) {
        Ok(guard) => Some(guard),
        Err(e) => {
            // Telemetry refused (no OTLP endpoint / Sentry DSN configured):
            // otelkit installs nothing on refusal, so without this fallback
            // the process is log-blind. Keep a plain stderr subscriber.
            eprintln!("otelkit init refused ({e}); stderr logging fallback active");
            use tracing_subscriber::EnvFilter;
            let _ = tracing_subscriber::fmt()
                .with_env_filter(
                    EnvFilter::try_new(&rust_log)
                        .unwrap_or_else(|_| EnvFilter::new("info")),
                )
                .with_writer(std::io::stderr)
                .try_init();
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

    // Application state: brand.toml when present (on-disk), env-var
    // fallback otherwise. brand.toml carries the brand identity, theme,
    // localization, and feature flags; secrets always come from env.
    let mut state = if std::path::Path::new(&config.brand_toml_path).exists() {
        match load_brand(&config) {
            Ok(brand_config) => {
                tracing::info!(
                    path = %config.brand_toml_path,
                    "brand.toml loaded"
                );
                AppState::new_with_brand_config(pool.clone(), config.clone(), brand_config)
                    .await
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "brand.toml parse failed - falling back to env-var config"
                );
                AppState::new(pool.clone(), config.clone()).await
            }
        }
    } else {
        tracing::info!(
            path = %config.brand_toml_path,
            "no brand.toml on disk - using env-var config"
        );
        AppState::new(pool.clone(), config.clone()).await
    };

    // HD Wallet (optional; enable the `wallet` feature for crypto rails)
    #[cfg(feature = "wallet")]
    if !config.wallet_mnemonic.is_empty() {
        if let Ok(wallet) = ecom_wallet::HdWallet::from_mnemonic(&config.wallet_mnemonic) {
            state = state.with_wallet(wallet);
            tracing::info!("HD wallet initialized");
        }
    }

    // Brand-wide email globals (Tera templates) — independent of whether
    // an email provider is configured; shared by NotificationService and
    // the abandoned-cart worker.
    let email_globals = Arc::new(ecom_email::templates::EmailGlobals::from_brand(
        state.brand_config(),
        config.public_base_url.clone(),
        state.brand_config().localization.default_locale.clone(),
    ));
    state = state.with_email_globals(email_globals.clone());

    // Email (optional): Resend client via env; queue drains in background.
    // The campaign dispatch worker lives here too: scheduled sends need
    // an email provider, so without one they stay `scheduled` by design.
    if let Ok(client) = ecom_email::EmailClient::from_env() {
        let queue = ecom_worker::EmailQueue::new(client.clone()).with_pool(pool.clone());
        let sender = queue.sender();
        let ns =
            ecom_worker::NotificationService::new(sender.clone(), email_globals.clone());
        state = state
            .with_email(client)
            .with_email_sender(sender.clone())
            .with_notifications(ns);
        tokio::spawn(async move { queue.run().await });

        // Scheduled campaign dispatch (M2 retention stack)
        let campaign_worker = ecom_worker::CampaignWorker::new(
            pool.clone(),
            sender,
            ecom_worker::CampaignWorkerConfig::default(),
        );
        tokio::spawn(async move { campaign_worker.run().await });
        tracing::info!("Email client initialized");
    }

    // Background workers
    spawn_workers(&pool, &config, &state, email_globals);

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

    // CORS: `cors_restrictive` validates origins and returns Result.
    let cors_origins: Vec<&str> = config.cors_origins.split(',').map(str::trim).collect();
    let cors = axum_stack::cors::cors_restrictive(&cors_origins, true)?;

    // HTTP server. The engine's `routes::routes()` already registers
    // top-level GET /health — do NOT merge axum-stack health routes
    // here (axum panics on the overlapping route at boot).
    let app = Router::new()
        .merge(routes::routes(state.clone()).with_state(state.clone()))
        .layer(axum::middleware::from_fn_with_state(
            suspension,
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
        .layer(cors)
        .layer(NormalizePathLayer::trim_trailing_slash());

    let addr = SocketAddr::from(([0, 0, 0, 0], config.port));
    tracing::info!("photonix-server listening on {addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(axum_stack::shutdown_signal())
        .await?;
    Ok(())
}

fn spawn_workers(
    pool: &sqlx::PgPool,
    config: &Config,
    state: &AppState,
    email_globals: Arc<ecom_email::templates::EmailGlobals>,
) {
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

    // ClickHouse analytics sink (G-ANALYTICS-02): disabled unless
    // CLICKHOUSE_URL is configured.
    {
        let ch = ecom_worker::ClickHouseSinkWorker::new(
            pool.clone(),
            ecom_worker::ClickHouseSinkConfig {
                url: config.clickhouse_url.clone(),
                database: config.clickhouse_database.clone(),
                ..Default::default()
            },
        );
        tokio::spawn(async move {
            let _ = ch.run().await;
        });
    }

    // Outbound merchant webhook dispatch (G-PLATFORM-01)
    let wh = ecom_worker::WebhookDispatcher::new(
        pool.clone(),
        ecom_worker::WebhookDispatcherConfig::default(),
    );
    tokio::spawn(async move {
        let _ = wh.run().await;
    });

    // Abandoned cart
    let ac = ecom_worker::AbandonedCartWorker::new(
        pool.clone(),
        Default::default(),
        email_globals,
    );
    let _ = config;
    let _ = state;
    tokio::spawn(async move {
        let _ = ac.run().await;
    });
}
