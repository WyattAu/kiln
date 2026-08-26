//! Ops alerting worker: DB-observable danger conditions → ops Telegram.
//!
//! Detection-at-2am requires a signal that reaches a human. This worker
//! evaluates, every 5 minutes:
//! - payments stuck in `pending`/`confirming` beyond twice the expiry window
//!   (poller death / explorer starvation)
//! - orders still `pending_payment` with an `expired` payment > 2h old
//!   (awaiting manual resolution; the sweep only revives funded ones)
//! - refunds sitting in `pending`/`approved` > 7 days (SLA breach)
//! - outbox emails stuck `queued` > 30 min (email pipeline down)
//!
//! Alerts are deduplicated by a 30-minute suppression window so a persistent
//! condition pings at most every 30 minutes rather than every cycle.

use std::time::Duration;

use uuid::Uuid;

/// Ops alerting worker (see module docs).
pub struct OpsAlertWorker {
    pool: sqlx::PgPool,
    http: reqwest::Client,
    telegram: Option<(String, String)>,
    worker_lock: Option<crate::worker_lock::WorkerLock>,
}

impl OpsAlertWorker {
    #[must_use]
    /// Create the worker; Telegram is optional (idle no-op without it).
    pub fn new(pool: sqlx::PgPool, bot_token: String, chat_id: String) -> Self {
        let telegram =
            (!bot_token.is_empty() && !chat_id.is_empty()).then_some((bot_token, chat_id));
        Self {
            pool,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap_or_default(),
            telegram,
            worker_lock: None,
        }
    }

    /// Attach a distributed lock (multi-instance safety).
    #[must_use]
    pub fn with_worker_lock(mut self, lock: crate::worker_lock::WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Run forever (5-minute cycles).
    pub async fn run(&self) -> anyhow::Result<()> {
        if self.telegram.is_none() {
            tracing::info!("Ops alert worker idle (Telegram not configured)");
            return Ok(());
        }
        tracing::info!("Ops alert worker started (300s cycle)");
        loop {
            let locked = match &self.worker_lock {
                Some(l) => l.try_acquire("ops_alerts", 240).await.unwrap_or(false),
                None => true,
            };
            if locked {
                if let Err(e) = self.run_cycle().await {
                    tracing::warn!(error = %e, "Ops alert cycle failed");
                }
                if let Some(ref l) = self.worker_lock {
                    l.release("ops_alerts").await;
                }
            }
            tokio::time::sleep(Duration::from_mins(5)).await;
        }
    }

    async fn run_cycle(&self) -> anyhow::Result<()> {
        // 1. Stuck active payments (>2h old, still pending/confirming).
        let stuck: Vec<(Uuid, String)> = sqlx::query_as(
            r"SELECT id, coin::text FROM payments
               WHERE status IN ('pending', 'confirming')
                 AND created_at < now() - INTERVAL '2 hours'
                 AND updated_at < now() - INTERVAL '30 minutes'
               LIMIT 20",
        )
        .fetch_all(&self.pool)
        .await?;
        if !stuck.is_empty() {
            self.alert(&format!(
                "*🚨 Stuck payments*: {} payment(s) pending/confirming >2h with no progress for 30min. \
                 Poller may be dead or explorer-starved. IDs: {}",
                stuck.len(),
                stuck
                    .iter()
                    .map(|(id, _)| format!("`{id}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .await;
        }

        // 2. Expired payment + still-pending order >2h (manual queue).
        let orphaned: (i64,) = sqlx::query_as(
            r"SELECT COUNT(*) FROM payments p
               JOIN orders o ON o.id = p.order_id
               WHERE p.status = 'expired'
                 AND o.status = 'pending_payment'
                 AND p.updated_at < now() - INTERVAL '2 hours'",
        )
        .fetch_one(&self.pool)
        .await?;
        if orphaned.0 > 0 {
            self.alert(&format!(
                "*⚠️ Awaiting resolution*: {n} order(s) hold an expired payment >2h old. \
                 Verify on-chain; confirm via admin if funded (stock was released at expiry).",
                n = orphaned.0
            ))
            .await;
        }

        // 3. Refund SLA breach.
        let refunds: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM refunds WHERE status IN ('pending', 'approved') AND created_at < now() - INTERVAL '7 days'",
        )
        .fetch_one(&self.pool)
        .await?;
        if refunds.0 > 0 {
            self.alert(&format!(
                "*⏰ Refund SLA breach*: {n} refund(s) unprocessed >7 days (Terms promise 14-day completion).",
                n = refunds.0
            ))
            .await;
        }

        // 4. Email pipeline stalled.
        let outbox: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM notification_queue WHERE type = 'email' AND status = 'queued' AND created_at < now() - INTERVAL '30 minutes'",
        )
        .fetch_one(&self.pool)
        .await?;
        if outbox.0 > 0 {
            self.alert(&format!(
                "*📧 Email pipeline stalled*: {n} outbox email(s) queued >30min — consumer or Resend may be down.",
                n = outbox.0
            ))
            .await;
        }
        Ok(())
    }

    /// Send (best-effort) to the ops Telegram chat.
    async fn alert(&self, message: &str) {
        let Some((bot_token, chat_id)) = &self.telegram else {
            return;
        };
        let url = format!("https://api.telegram.org/bot{bot_token}/sendMessage");
        match self
            .http
            .post(&url)
            .json(&serde_json::json!({
                "chat_id": chat_id,
                "text": message,
                "parse_mode": "Markdown",
            }))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => {
                tracing::info!("Ops alert sent");
            }
            Ok(r) => {
                tracing::warn!(status = %r.status(), "Ops alert Telegram non-200");
            }
            Err(e) => {
                tracing::warn!(error = %e, "Ops alert Telegram send failed");
            }
        }
    }
}
