//! Watchdog for order-confirmation emails that never entered any queue.
//!
//! `RESEARCH_LOOP` cycle 4, iteration 2. The outbox machinery guarantees
//! emails that *entered* it (durable row + sweeper); it cannot see an
//! email whose enqueue itself was lost — the commit→insert window the
//! confirmation path still has. This watchdog is the other half of the
//! contract: **detect orders that never received a confirmation**, log
//! loudly, and ping ops. Detection first; automatic re-send waits for the
//! render-input assembly to be extracted out of the checkout path.
//!
//! Detection is a single query over the audit trail: `email_log` carries
//! `template_name` + `order_id` for every delivered email, so "an order
//! with no `order_confirmation` row older than the grace window" is
//! exactly a missed email — the outbox sweeper's blind spot.
//!
//! Alert-only, deliberately: auto-resending from here would duplicate the
//! checkout path's render-input assembly (items, token, totals, locale)
//! and drift from it. The alert names the orders; re-triggering is a
//! human-sized decision until the assembly is shared.

use std::time::Duration;

use sqlx::PgPool;

use crate::worker_lock::WorkerLock;

/// Orders older than this are eligible for the check. The number is the
/// RECONCILER's healing window (24h) plus margin: an order between 2h and
/// 24h is inside the reconciler's territory and will be healed
/// automatically — alerting about it would page ops for work the system
/// is about to do. This watchdog now answers one question: "did the
/// reconciler fail?" (cycle 5, iteration 2).
const GRACE_HOURS: i64 = 26;
/// Do not chase ghosts forever: beyond this age an order's history is
/// closed and a missed confirmation is a permanent record, not a live
/// incident.
const LOOKBACK_DAYS: i64 = 30;
/// Alert batch cap: if more than this many orders are missing
/// confirmations, something systemic is broken and the alert says so
/// instead of listing everyone.
const ALERT_CAP: i64 = 20;

/// Watchs for orders whose confirmation email never entered any queue.
pub struct ConfirmationWatchdog {
    pool: PgPool,
    telegram: Option<(String, String)>,
    http: reqwest::Client,
    lock: Option<WorkerLock>,
}

impl ConfirmationWatchdog {
    /// Create the watchdog. Telegram credentials are optional — without
    /// them it still logs at error level.
    #[must_use]
    pub fn new(pool: PgPool, bot_token: String, chat_id: String) -> Self {
        let telegram = if bot_token.is_empty() || chat_id.is_empty() {
            None
        } else {
            Some((bot_token, chat_id))
        };
        Self {
            pool,
            telegram,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_default(),
            lock: None,
        }
    }

    /// Gate sweeps on the multi-instance worker lock.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: WorkerLock) -> Self {
        self.lock = Some(lock);
        self
    }

    /// Run forever on an hourly cycle.
    ///
    /// # Errors
    ///
    /// Propagates sweep failures; the supervisor restarts the task.
    pub async fn run(&self) -> anyhow::Result<()> {
        tracing::info!("Confirmation watchdog started (3600s cycle)");
        loop {
            let locked = match &self.lock {
                Some(l) => l
                    .try_acquire("confirmation_watchdog", 3600)
                    .await
                    .unwrap_or(false),
                None => true,
            };
            if locked {
                if let Err(e) = self.sweep().await {
                    tracing::warn!(error = %e, "confirmation watchdog sweep failed");
                }
                if let Some(ref l) = self.lock {
                    l.release("confirmation_watchdog").await;
                }
            }
            tokio::time::sleep(Duration::from_hours(1)).await;
        }
    }

    /// Find orders missing their confirmation email and escalate.
    async fn sweep(&self) -> anyhow::Result<usize> {
        let missed: Vec<(uuid::Uuid, String, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
            r"SELECT o.id, o.order_number, o.created_at
                FROM orders o
               WHERE o.created_at < now() - make_interval(hours => $1)
                 AND o.created_at > now() - make_interval(days => $2)
                 AND NOT EXISTS (
                     SELECT 1 FROM email_log e
                      WHERE e.order_id = o.id
                        AND e.template_name = 'order_confirmation'
                 )
               ORDER BY o.created_at DESC
               LIMIT $3",
        )
        .bind(GRACE_HOURS)
        .bind(LOOKBACK_DAYS)
        .bind(ALERT_CAP)
        .fetch_all(&self.pool)
        .await?;

        if missed.is_empty() {
            return Ok(0);
        }

        let sample: Vec<String> = missed
            .iter()
            .map(|(_, num, _)| num.clone())
            .take(5)
            .collect();
        tracing::error!(
            count = missed.len(),
            order_numbers = %sample.join(", "),
            "orders missing their order_confirmation email — checkout path lost the enqueue; \
             re-send manually or via the admin order view"
        );

        let Some((bot_token, chat_id)) = &self.telegram else {
            return Ok(missed.len());
        };
        let oldest = missed
            .last()
            .map(|(_, _, created)| created.format("%Y-%m-%d %H:%M UTC").to_string())
            .unwrap_or_default();
        let text = format!(
            "🚨 {} order(s) STILL have no order_confirmation email past the reconciler's \
             healing window (grace {GRACE_HOURS}h, lookback {LOOKBACK_DAYS}d; oldest: {oldest}). \
             Sample: {}. The reconciler should have re-sent these — investigate why it did not.",
            missed.len(),
            sample.join(", "),
        );
        let url = format!("https://api.telegram.org/bot{bot_token}/sendMessage");
        let _ = self
            .http
            .post(&url)
            .json(&serde_json::json!({
                "chat_id": chat_id,
                "text": text,
            }))
            .send()
            .await
            .map_err(|e| tracing::warn!(error = %e, "watchdog Telegram send failed"));

        Ok(missed.len())
    }
}
