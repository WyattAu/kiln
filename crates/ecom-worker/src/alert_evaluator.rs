//! Alert rule evaluator.
//!
//! Reads `alert_rules`, computes live metrics, evaluates threshold
//! conditions, writes `alert_history`, and notifies via Telegram. This is
//! the engine that makes the alerting surface (rules CRUD, history, SSE
//! terminal ticker) functional.
//!
//! Runs on a 5-minute cycle alongside the `ops_alerts` worker (which
//! handles hardcoded checks; this handles USER-DEFINED rules).

use std::time::Duration;

use rust_decimal::Decimal;
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Metrics the evaluator can compute, keyed by the `alert_rules.metric` value.
const SUPPORTED_METRICS: &[&str] = &[
    "low_stock",
    "payment_failures",
    "high_refund_rate",
    "order_volume",
    "pending_payments",
    "expired_pending_orders",
    "failed_emails",
];

/// Evaluates user-defined alert rules and writes trigger history.
pub struct AlertEvaluator {
    pool: PgPool,
    http: reqwest::Client,
    telegram: Option<(String, String)>,
    worker_lock: Option<crate::worker_lock::WorkerLock>,
}

impl AlertEvaluator {
    #[must_use]
    /// Create the evaluator. Telegram is optional (idle without it).
    pub fn new(pool: PgPool, bot_token: String, chat_id: String) -> Self {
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
        tracing::info!("Alert evaluator started (300s cycle)");
        loop {
            let locked = match &self.worker_lock {
                Some(l) => l.try_acquire("alert_evaluator", 240).await.unwrap_or(false),
                None => true,
            };
            if locked {
                if let Err(e) = self.evaluate_all().await {
                    tracing::warn!(error = %e, "Alert evaluator cycle failed");
                }
                if let Some(ref l) = self.worker_lock {
                    l.release("alert_evaluator").await;
                }
            }
            tokio::time::sleep(Duration::from_mins(5)).await;
        }
    }

    /// Evaluate every enabled rule across all supported metrics.
    async fn evaluate_all(&self) -> anyhow::Result<()> {
        for metric in SUPPORTED_METRICS {
            let rules = sqlx::query_as::<_, (Uuid, String, Decimal, String, String)>(
                "SELECT id, name, threshold, operator, channel \
                 FROM alert_rules WHERE metric = $1 AND is_enabled = true",
            )
            .bind(metric)
            .fetch_all(&self.pool)
            .await?;

            if rules.is_empty() {
                continue;
            }

            let Some(actual) = self.compute_metric(metric).await? else {
                continue;
            };

            for (rule_id, name, threshold, operator, channel) in rules {
                let triggered = match operator.as_str() {
                    "gte" => actual >= threshold,
                    "lte" => actual <= threshold,
                    "gt" => actual > threshold,
                    "lt" => actual < threshold,
                    "eq" => actual == threshold,
                    _ => false,
                };

                if triggered {
                    // Dedup: skip if this rule fired in the last 30 minutes
                    let recent: (i64,) = sqlx::query_as(
                        "SELECT COUNT(*) FROM alert_history \
                         WHERE rule_id = $1 AND sent_at > now() - INTERVAL '30 minutes'",
                    )
                    .bind(rule_id)
                    .fetch_one(&self.pool)
                    .await?;
                    if recent.0 > 0 {
                        continue;
                    }

                    // Write alert_history
                    sqlx::query(
                        "INSERT INTO alert_history (rule_id, rule_name, metric, threshold, actual_value, channel, status) \
                         VALUES ($1, $2, $3, $4, $5, $6, 'sent')",
                    )
                    .bind(rule_id)
                    .bind(&name)
                    .bind(metric)
                    .bind(threshold)
                    .bind(actual)
                    .bind(&channel)
                    .execute(&self.pool)
                    .await?;

                    tracing::warn!(
                        rule = %name,
                        metric,
                        threshold = %threshold,
                        actual = %actual,
                        "ALERT TRIGGERED"
                    );

                    // Notify
                    if channel.contains("both") || channel.contains("webhook") {
                        self.notify_telegram(&format!(
                            "🚨 *{name}* — {metric} = {actual} (threshold {operator} {threshold})"
                        ))
                        .await;
                    }
                }
            }
        }
        Ok(())
    }

    /// Compute the current value for a named metric.
    /// Returns `None` when the metric query fails (don't alert on infra errors).
    async fn compute_metric(&self, metric: &str) -> anyhow::Result<Option<Decimal>> {
        let value: Option<(Decimal,)> = match metric {
            "low_stock" => {
                sqlx::query_as(
                    "SELECT COUNT(*)::decimal FROM product_variants pv \
                     WHERE pv.is_active = true \
                       AND COALESCE((SELECT SUM(b.remaining_quantity) FROM batches b \
                                    WHERE b.product_variant_id = pv.id AND b.status = 'active' \
                                    AND b.deleted_at IS NULL), 0) < 10",
                )
                .fetch_optional(&self.pool)
                .await?
            }
            "payment_failures" => {
                sqlx::query_as(
                    "SELECT COUNT(*)::decimal FROM payments \
                     WHERE status = 'failed' AND updated_at > now() - INTERVAL '1 hour'",
                )
                .fetch_optional(&self.pool)
                .await?
            }
            "high_refund_rate" => {
                sqlx::query_as(
                    "SELECT COALESCE(\
                        (SELECT COUNT(*)::decimal FROM refunds WHERE created_at > now() - INTERVAL '24 hours') \
                        / NULLIF(\
                            (SELECT COUNT(*)::decimal FROM orders WHERE created_at > now() - INTERVAL '24 hours'), 0\
                        ) * 100, 0)",
                )
                .fetch_optional(&self.pool)
                .await?
            }
            "order_volume" => {
                sqlx::query_as(
                    "SELECT COUNT(*)::decimal FROM orders WHERE created_at > now() - INTERVAL '1 hour'",
                )
                .fetch_optional(&self.pool)
                .await?
            }
            "pending_payments" => {
                sqlx::query_as(
                    "SELECT COUNT(*)::decimal FROM orders WHERE status = 'pending_payment' \
                     AND created_at > now() - INTERVAL '2 hours'",
                )
                .fetch_optional(&self.pool)
                .await?
            }
            "expired_pending_orders" => {
                sqlx::query_as(
                    "SELECT COUNT(*)::decimal FROM payments p \
                     JOIN orders o ON o.id = p.order_id \
                     WHERE p.status = 'expired' AND o.status = 'pending_payment' \
                       AND p.updated_at < now() - INTERVAL '2 hours'",
                )
                .fetch_optional(&self.pool)
                .await?
            }
            "failed_emails" => {
                sqlx::query_as(
                    "SELECT COUNT(*)::decimal FROM email_log \
                     WHERE delivery_status = 'bounced' AND created_at > now() - INTERVAL '1 hour'",
                )
                .fetch_optional(&self.pool)
                .await?
            }
            _ => None,
        };
        Ok(value.map(|(v,)| v))
    }

    /// Best-effort Telegram notification.
    async fn notify_telegram(&self, message: &str) {
        let Some((bot_token, chat_id)) = &self.telegram else {
            return;
        };
        let url = format!("https://api.telegram.org/bot{bot_token}/sendMessage");
        let _ = self
            .http
            .post(&url)
            .json(&serde_json::json!({
                "chat_id": chat_id,
                "text": message,
                "parse_mode": "Markdown",
            }))
            .send()
            .await
            .map_err(|e| tracing::warn!(error = %e, "Alert Telegram send failed"));
    }
}
