//! ClickHouse sink worker (G-ANALYTICS-02 slice 1).
//!
//! Ships a rolling 24h window of orders into the ClickHouse mirror
//! (`orders_mirror`, ReplacingMergeTree — idempotent re-inserts dedupe
//! on merge). Disabled unless `CLICKHOUSE_URL` is configured (e.g.
//! `http://127.0.0.1:8123`); bring ClickHouse up with
//! `docker compose -f docker-compose.analytics.yml up -d`.
//!
//! Page-view mirroring is intentionally deferred: page_views is the
//! highest-volume table and slice 1 proves the plane with orders only.

use std::sync::Arc;
use std::time::Duration;

use shutdown_kit::ShutdownGuard;
use sqlx::postgres::PgPool;
use worker_kit::{Job, JitterPolicy, JobError, JobSpec, Trigger, WorkerSupervisor};

/// One mirrored order row: (id, order_number, status, total,
/// display_currency, customer_key, created_at, updated_at).
type OrderMirrorRow = (
    uuid::Uuid,
    String,
    String,
    rust_decimal::Decimal,
    Option<String>,
    Option<String>,
    chrono::DateTime<chrono::Utc>,
    chrono::DateTime<chrono::Utc>,
);

#[derive(Debug, Clone)]
pub struct ClickHouseSinkConfig {
    /// ClickHouse HTTP base (empty string = worker disabled).
    pub url: String,
    /// ClickHouse database. Default: `analytics`.
    pub database: String,
    /// Sync cycle interval. Default: 60s.
    pub interval_secs: u64,
    /// Rolling window re-synced each cycle. Default: 24h.
    pub window_hours: i64,
}

impl Default for ClickHouseSinkConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            database: "analytics".to_string(),
            interval_secs: 60,
            window_hours: 24,
        }
    }
}

/// The sink worker.
#[derive(Clone)]
pub struct ClickHouseSinkWorker {
    pool: PgPool,
    config: ClickHouseSinkConfig,
    client: reqwest::Client,
}

impl ClickHouseSinkWorker {
    #[must_use]
    pub fn new(pool: PgPool, config: ClickHouseSinkConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { pool, config, client }
    }

    /// Run the sync loop forever (no-op cycle when disabled).
    ///
    /// Scheduled by `worker-kit` (estate dogfood adoption 2026-11-22,
    /// =0.3.2): jittered interval, graceful drain, per-job status —
    /// replacing the hand-rolled sleep loop. `use_breaker` stays off:
    /// a local-DB sweep in a single-instance app should keep retrying
    /// through transient CH errors rather than pause (crate guidance).
    pub async fn run(&self) {
        // Disabled: park forever without a supervisor.
        if self.config.url.trim().is_empty() {
            loop {
                tokio::time::sleep(Duration::from_secs(300)).await;
            }
        }
        // Schema catch-up once per boot (idempotent ALTER for mirrors
        // created before the customer_key column; fresh installs get it
        // from init.sql).
        if let Err(e) = self.ensure_orders_columns().await {
            tracing::warn!(error = %e, "clickhouse orders_mirror column ensure failed");
        }

        let worker = Arc::new(self.clone());
        let interval = Duration::from_secs(self.config.interval_secs.max(1));
        let job: worker_kit::Job = Arc::new(move |_ctx| {
            let w = Arc::clone(&worker);
            Box::pin(async move { w.sync_cycle().await.map_err(worker_kit::JobError::new) })
        });
        let mut spec = worker_kit::JobSpec::new(
            "clickhouse-sink",
            worker_kit::Trigger::Interval(interval),
            job,
        );
        // First flush shortly after startup (fresh containers repopulate
        // on boot instead of one interval later); keep retrying through
        // transient CH errors.
        spec.fire_at_start = true;
        spec.use_breaker = false;

        let mut sup = worker_kit::WorkerSupervisor::new(shutdown_kit::ShutdownGuard::new());
        sup.jitter(worker_kit::JitterPolicy::new(0.1));
        sup.drain_cap(Duration::from_secs(30));
        sup.register(spec).expect("register clickhouse-sink job");
        Arc::new(sup).run().await;
    }

    async fn ensure_orders_columns(&self) -> anyhow::Result<()> {
        let stmt = format!(
            "ALTER TABLE {}.orders_mirror ADD COLUMN IF NOT EXISTS customer_key String",
            self.config.database
        );
        // POST with the query as the body: GET implies readonly in
        // ClickHouse, and a bodyless POST is rejected with 411 Length
        // Required. Carrying the query as the body sets
        // Content-Length, so the ALTER is accepted (same transport the
        // JSONEachRow inserts use).
        let resp = self
            .client
            .post(self.config.url.trim_end_matches('/'))
            .body(stmt)
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("clickhouse alter returned {}: {}", status, body);
        }
        Ok(())
    }

    /// One sync cycle: rolling-window orders + page views → JSONEachRow
    /// inserts. Idempotent (ReplacingMergeTree dedupes on merge).
    ///
    /// # Errors
    ///
    /// Propagates store and ClickHouse HTTP failures.
    pub async fn sync_cycle(&self) -> anyhow::Result<()> {
        self.sync_orders().await?;
        self.sync_order_items().await?;
        self.sync_catalog().await?;
        self.sync_page_views().await?;
        Ok(())
    }

    /// Rolling-window order line items (joined with their order for
    /// status), for CH-side product aggregations.
    async fn sync_order_items(&self) -> anyhow::Result<()> {
        let rows: Vec<(uuid::Uuid, String, String, rust_decimal::Decimal, i32, String)> = sqlx::query_as(
            r"SELECT oi.order_id, oi.product_name, oi.variant_name,
                      oi.price, oi.quantity, o.status::text
                 FROM order_items oi
                 JOIN orders o ON o.id = oi.order_id
                WHERE o.updated_at > now() - ($1 || ' hours')::interval",
        )
        .bind(self.config.window_hours)
        .fetch_all(&self.pool)
        .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let now = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let mut body = String::new();
        for (order_id, product_name, variant_name, price, quantity, status) in &rows {
            body.push_str(&serde_json::json!({
                "order_id": order_id,
                "product_name": product_name,
                "variant_name": variant_name,
                "price": price.to_string(),
                "quantity": quantity,
                "status": status,
                "synced_at": now,
            }).to_string());
            body.push('\n');
        }
        let stmt = format!(
            "INSERT INTO {}.order_items_mirror FORMAT JSONEachRow",
            self.config.database
        );
        let resp = self
            .client
            .post(self.config.url.trim_end_matches('/'))
            .query(&[("query", stmt)])
            .body(body)
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("clickhouse line-item insert returned {}", resp.status());
        }
        tracing::info!(rows = rows.len(), "clickhouse line-item sink cycle complete");
        Ok(())
    }

    /// Full catalog mirror (small table: few thousand rows, full sync
    /// each cycle is fine; ReplacingMergeTree dedupes by slug).
    async fn sync_catalog(&self) -> anyhow::Result<()> {
        let rows: Vec<(uuid::Uuid, String, String, Option<rust_decimal::Decimal>, bool)> = sqlx::query_as(
            r"SELECT id, slug, name, display_price, is_active FROM products ORDER BY slug",
        )
        .fetch_all(&self.pool)
        .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let now = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let mut body = String::new();
        for (id, slug, name, price, active) in &rows {
            body.push_str(&serde_json::json!({
                "id": id,
                "slug": slug,
                "name": name,
                "display_price": price.map(|p| p.to_string()),
                "is_active": active,
                "synced_at": now,
            }).to_string());
            body.push('\n');
        }
        let stmt = format!(
            "INSERT INTO {}.catalog_mirror FORMAT JSONEachRow",
            self.config.database
        );
        let resp = self
            .client
            .post(self.config.url.trim_end_matches('/'))
            .query(&[("query", stmt)])
            .body(body)
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("clickhouse catalog insert returned {}", resp.status());
        }
        tracing::info!(rows = rows.len(), "clickhouse catalog sink cycle complete");
        Ok(())
    }

    /// Rolling-window page views.
    async fn sync_page_views(&self) -> anyhow::Result<()> {
        let rows: Vec<(uuid::Uuid, String, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
            r"SELECT id, page_type, created_at
                 FROM page_views
                WHERE created_at > now() - ($1 || ' hours')::interval",
        )
        .bind(self.config.window_hours)
        .fetch_all(&self.pool)
        .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let mut body = String::new();
        for (id, page_type, created_at) in &rows {
            body.push_str(&serde_json::json!({
                "id": id,
                "page_type": page_type,
                "created_at": created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
            }).to_string());
            body.push('\n');
        }
        let stmt = format!(
            "INSERT INTO {}.page_views_mirror FORMAT JSONEachRow",
            self.config.database
        );
        let resp = self
            .client
            .post(self.config.url.trim_end_matches('/'))
            .query(&[("query", stmt)])
            .body(body)
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("clickhouse page-view insert returned {}", resp.status());
        }
        tracing::info!(rows = rows.len(), "clickhouse page-view sink cycle complete");
        Ok(())
    }

    /// Rolling-window orders.
    async fn sync_orders(&self) -> anyhow::Result<()> {
        let rows: Vec<OrderMirrorRow> = sqlx::query_as(
            r"SELECT id, order_number, status::text, total,
                      display_currency, lower(email), created_at, updated_at
                 FROM orders
                WHERE updated_at > now() - ($1 || ' hours')::interval",
        )
        .bind(self.config.window_hours)
        .fetch_all(&self.pool)
        .await?;

        if rows.is_empty() {
            return Ok(());
        }

        let mut body = String::new();
        for (id, order_number, status, total, currency, customer_key, created_at, updated_at) in &rows
        {
            let currency = currency.clone().unwrap_or_else(|| "GBP".to_string());
            let customer_key = customer_key.clone().unwrap_or_default();
            body.push_str(&serde_json::json!({
                "id": id,
                "order_number": order_number,
                "status": status,
                "total": total.to_string(),
                "currency": currency,
                "customer_key": customer_key,
                "created_at": created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
                "updated_at": updated_at.format("%Y-%m-%d %H:%M:%S").to_string(),
            }).to_string());
            body.push('\n');
        }

        let stmt = format!(
            "INSERT INTO {}.orders_mirror FORMAT JSONEachRow",
            self.config.database
        );
        let resp = self
            .client
            .post(self.config.url.trim_end_matches('/'))
            .query(&[("query", stmt)])
            .body(body)
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("clickhouse insert returned {}", resp.status());
        }
        tracing::info!(rows = rows.len(), "clickhouse sink cycle complete");
        Ok(())
    }
}
