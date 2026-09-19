//! Kiln ID binary: config → pool → migrations → axum app.
//!
//! Scaffold milestone: health/info surface + schema convergence. The
//! `/auth` compat router and OIDC endpoints land in milestones 2-3 (see
//! the crate docs).

use anyhow::Context;
use axum::Json;
use clap::Parser;
use ecom_identity::IdentityConfig;

#[derive(Clone)]
struct AppState {
    config: std::sync::Arc<IdentityConfig>,
    pool: sqlx::PgPool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "kiln_id=info,tower_http=info".into()),
        )
        .init();

    let config = IdentityConfig::parse();
    tracing::info!("{}", config.summary());

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&config.database_url)
        .await
        .context("connect to identity database")?;

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .context("identity migrations")?;
    tracing::info!("identity schema converged");

    let port = config.port;
    let state = AppState {
        config: std::sync::Arc::new(config),
        pool,
    };

    // Milestone 2: the /auth compat surface (same JSON shapes as the
    // brand surface, same ecom_auth token dialect — brand middleware
    // validates unchanged). Mounted at the brand-identical prefix.
    let compat_state = ecom_identity::compat::CompatState {
        pool: state.pool.clone(),
        jwt_secret: std::sync::Arc::new(state.config.jwt_secret.clone()),
        mfa_secret: state.config.mfa_secret.clone().map(std::sync::Arc::new),
        issuer_name: "Kiln ID".to_string(),
        staff_mfa_required: state.config.staff_mfa_required,
    };

    let app = axum::Router::new()
        .route("/health", axum::routing::get(health))
        .route("/api/id/v1/info", axum::routing::get(info))
        // nest_service: the compat router carries its own state.
        .nest_service("/api/v1/auth", ecom_identity::compat::router(compat_state))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
        .await
        .with_context(|| format!("bind 0.0.0.0:{port}"))?;
    tracing::info!(port, "kiln-id listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutdown signal");
        })
        .await?;
    Ok(())
}

async fn health(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Json<serde_json::Value> {
    let db = sqlx::query("SELECT 1").execute(&state.pool).await.is_ok();
    Json(serde_json::json!({
        "status": if db { "ok" } else { "degraded" },
        "database": if db { "connected" } else { "unreachable" },
        "service": "kiln-id",
    }))
}

async fn info(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "service": "kiln-id",
        "issuer": state.config.public_base_url,
        "milestone": "2-compat-auth",
        "flows": ["compat-auth", "oidc-code-pkce (planned)"],
    }))
}
