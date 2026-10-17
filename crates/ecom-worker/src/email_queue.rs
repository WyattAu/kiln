//! Bounded email queue with retry logic and optional Redis backend.
//!
//! Replaces fire-and-forget `tokio::spawn` email sends with a queue that
//! provides backpressure, automatic retries, and structured error logging.
//!
//! When Redis is available, emails are enqueued to the Redis job queue for
//! durable processing. When Redis is unavailable, falls back to the
//! flume-based in-memory queue.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use ecom_email::EmailClient;
use tracing;
use uuid::Uuid;

use crate::job_queue::JobQueue;

/// An email job to be sent asynchronously.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EmailJob {
    /// Durable outbox row (`notification_queue.id`) — when Some, the
    /// consumer marks the row sent/failed so the outbox sweeper can
    /// recover jobs lost to process death.
    pub outbox_id: Option<Uuid>,
    /// Recipient email address.
    pub to: String,
    /// Email subject line.
    pub subject: String,
    /// Rendered HTML body.
    pub html: String,
    /// Order this email relates to (`None` for order-less emails).
    pub order_id: Option<Uuid>,
    /// Explicit template name for the audit log (`None` = inferred from subject).
    pub template_name: Option<String>,
    /// Number of prior attempts (0 for first attempt).
    pub retries: u32,
}

/// Background email consumer. Pulls jobs from a `flume` channel and sends them
/// via the Resend API with retry logic.
pub struct EmailQueue {
    pool: Option<sqlx::PgPool>,
    rx: flume::Receiver<EmailJob>,
    tx: flume::Sender<EmailJob>,
    client: EmailClient,
}

/// Cloneable handle for sending email jobs into the queue.
///
/// Supports both Redis-backed and flume-based backends.
#[derive(Clone)]
pub struct EmailSender {
    tx: flume::Sender<EmailJob>,
    redis_queue: Option<Arc<JobQueue>>,
    pool: Option<sqlx::PgPool>,
}

const MAX_RETRIES: u32 = 3;
const RETRY_BASE_DELAY: Duration = Duration::from_secs(2);
const QUEUE_CAPACITY: usize = 256;

impl EmailQueue {
    /// Create a new email queue backed by a bounded `flume` channel.
    #[must_use]
    pub fn new(client: EmailClient) -> Self {
        let (tx, rx) = flume::bounded(QUEUE_CAPACITY);
        Self {
            rx,
            tx,
            client,
            pool: None,
        }
    }

    /// Attach a DB pool so emails are also persisted to the durable outbox
    /// (`notification_queue`): a crash between the paid-transition and the
    /// flume enqueue used to lose the payment email forever.
    #[must_use]
    pub fn with_pool(mut self, pool: sqlx::PgPool) -> Self {
        self.pool = Some(pool);
        self
    }

    /// Return a cloneable sender handle for enqueueing jobs.
    #[must_use]
    pub fn sender(&self) -> EmailSender {
        EmailSender {
            tx: self.tx.clone(),
            redis_queue: None,
            pool: self.pool.clone(),
        }
    }

    /// Return a cloneable sender handle with Redis backing.
    #[must_use]
    pub fn sender_with_redis(&self, redis_queue: Arc<JobQueue>) -> EmailSender {
        EmailSender {
            tx: self.tx.clone(),
            redis_queue: Some(redis_queue),
            pool: self.pool.clone(),
        }
    }

    /// Run the consumer loop. This future runs forever (until all senders are
    /// dropped and the channel drains).
    pub async fn run(&self) {
        tracing::info!("Email queue consumer started");
        while let Ok(job) = self.rx.recv_async().await {
            let to = job.to.clone();
            let subject = job.subject.clone();
            let send_result = match (job.order_id, job.template_name.as_deref()) {
                (Some(order_id), Some(template)) => {
                    self.client
                        .send_for_order(order_id, &to, &subject, &job.html, template)
                        .await
                }
                _ => self.client.send(&to, &subject, &job.html).await,
            };
            match send_result {
                Ok(result) => {
                    tracing::info!(
                        message_id = %result.message_id,
                        to = %to,
                        "Email sent successfully"
                    );
                    if let (Some(id), Some(pool)) = (job.outbox_id, self.pool.as_ref()) {
                        let _ = sqlx::query(
                            "UPDATE notification_queue SET status = 'sent', last_attempt_at = now() WHERE id = $1",
                        )
                        .bind(id)
                        .execute(pool)
                        .await;
                    }
                }
                Err(e) if job.retries < MAX_RETRIES => {
                    let delay = RETRY_BASE_DELAY * 2u32.pow(job.retries);
                    tracing::warn!(
                        error = %e,
                        to = %to,
                        retries = job.retries + 1,
                        delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                        "Email failed, re-enqueueing with backoff"
                    );
                    // Re-enqueue with incremented retry count after a delay.
                    let tx = self.tx.clone();
                    let retry_job = EmailJob {
                        retries: job.retries + 1,
                        ..job.clone()
                    };
                    tokio::spawn(async move {
                        tokio::time::sleep(delay).await;
                        let _ = tx.send_async(retry_job).await;
                    });
                }
                Err(e) => {
                    tracing::error!(
                        error = %e,
                        to = %to,
                        retries = job.retries,
                        "Email permanently failed after max retries"
                    );
                    if let (Some(id), Some(pool)) = (job.outbox_id, self.pool.as_ref()) {
                        let _ = sqlx::query(
                            "UPDATE notification_queue SET status = 'failed', attempts = $2, last_attempt_at = now() WHERE id = $1",
                        )
                        .bind(id)
                        .bind(i32::try_from(job.retries).unwrap_or(i32::MAX) + 1)
                        .execute(pool)
                        .await;
                    }
                }
            }
        }
        tracing::info!("Email queue consumer stopped");
    }
}

impl EmailSender {
    /// The underlying channel sender (used by the outbox sweeper to
    /// re-inject orphaned jobs into the normal consumer path).
    #[must_use]
    pub fn channel(&self) -> flume::Sender<EmailJob> {
        self.tx.clone()
    }

    /// Pool accessor for the outbox sweeper.
    #[must_use]
    pub fn pool(&self) -> Option<sqlx::PgPool> {
        self.pool.clone()
    }
    /// Enqueue an email for async delivery.
    ///
    /// If a Redis queue is available, enqueues to Redis for durable processing.
    /// Otherwise, falls back to the in-memory flume channel.
    ///
    /// # Errors
    ///
    /// Returns an error if both Redis and flume channels fail.
    pub async fn send(&self, to: &str, subject: &str, html: &str) -> Result<()> {
        self.send_meta(to, subject, html, None, None).await
    }

    /// Enqueue an order-associated email with an explicit template name for
    /// the audit log (threads `order_id` + `template_name` into the
    /// [`EmailLogEvent`] emitted on delivery).
    ///
    /// # Errors
    ///
    /// Returns an error if both Redis and flume channels fail.
    pub async fn send_for_order(
        &self,
        order_id: Uuid,
        to: &str,
        subject: &str,
        html: &str,
        template_name: &str,
    ) -> Result<()> {
        self.send_meta(to, subject, html, Some(order_id), Some(template_name))
            .await
    }

    async fn send_meta(
        &self,
        to: &str,
        subject: &str,
        html: &str,
        order_id: Option<Uuid>,
        template_name: Option<&str>,
    ) -> Result<()> {
        // SECURITY/RELIABILITY FIX: the Redis job-queue path is DISABLED for
        // email. `dequeue_job` has no production consumer — emails enqueued
        // to Redis were never sent (silent black hole whenever REDIS_URL was
        // configured). The flume channel has a real consumer with retries.
        // Redis remains in use for rate limits and worker locks only.
        if self.redis_queue.is_some() {
            tracing::debug!(
                to = %to,
                "Redis email path disabled (no consumer) — using flume channel"
            );
        }

        // Durable outbox FIRST: the row survives process death. The flume
        // consumer marks it sent/failed; a sweeper re-sends rows still
        // 'queued' after the in-process path should have handled them.
        let outbox_id = if let Some(pool) = &self.pool {
            // RESEARCH_LOOP cycle 3, iteration 4: the durable row is the
            // ONLY thing that makes this email recoverable (the sweeper
            // re-sends rows left 'queued' by a dead process). Swallowing an
            // insert failure here produces a receipt-less send: delivered
            // by luck, unrecoverable if the process dies first, and
            // invisible to the sweeper. Same defect class as the webhook
            // ack-without-durability fix — retry, then fail loudly.
            const OUTBOX_ATTEMPTS: u32 = 3;
            let mut last_err = None;
            let mut outbox_id = None;
            for attempt in 1..=OUTBOX_ATTEMPTS {
                match sqlx::query_scalar::<_, Uuid>(
                    "INSERT INTO notification_queue (type, recipient, subject, body, status, attempts)
                     VALUES ('email', $1, $2, $3, 'queued', 0) RETURNING id",
                )
                .bind(to)
                .bind(subject)
                .bind(html)
                .fetch_one(pool)
                .await
                {
                    Ok(id) => {
                        outbox_id = Some(id);
                        break;
                    }
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            to = %to,
                            attempt,
                            "outbox insert failed — retrying",
                        );
                        last_err = Some(e);
                        if attempt < OUTBOX_ATTEMPTS {
                            tokio::time::sleep(std::time::Duration::from_millis(
                                200 * u64::from(attempt),
                            ))
                            .await;
                        }
                    }
                }
            }
            if let Some(id) = outbox_id {
                Some(id)
            } else {
                tracing::error!(
                    to = %to,
                    "email WITHOUT a durable receipt: outbox insert failed {} times —                          the sweeper cannot recover this send",
                    OUTBOX_ATTEMPTS,
                );
                // Fail the send: the caller logs an error that is
                // alertable, instead of a receipt-less enqueue that
                // looks healthy.
                let cause: anyhow::Error = last_err.map_or_else(
                    || anyhow::anyhow!("outbox insert failed"),
                    anyhow::Error::from,
                );
                return Err(
                    cause.context("email outbox insert failed after retries — send refused")
                );
            }
        } else {
            None
        };

        self.tx
            .send_async(EmailJob {
                outbox_id,
                to: to.to_string(),
                subject: subject.to_string(),
                html: html.to_string(),
                order_id,
                template_name: template_name.map(str::to_string),
                retries: 0,
            })
            .await
            .context("Email queue full or disconnected")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_job_serialization_roundtrip() {
        let job = EmailJob {
            outbox_id: None,
            to: "test@example.com".to_string(),
            subject: "Order Confirmation".to_string(),
            html: "<h1>Hello</h1>".to_string(),
            retries: 0,
            order_id: None,
            template_name: None,
        };

        let json = serde_json::to_string(&job).unwrap();
        let deserialized: EmailJob = serde_json::from_str(&json).unwrap();

        assert_eq!(job.to, deserialized.to);
        assert_eq!(job.subject, deserialized.subject);
        assert_eq!(job.html, deserialized.html);
        assert_eq!(job.retries, deserialized.retries);
    }

    #[test]
    fn email_job_clone() {
        let job = EmailJob {
            outbox_id: None,
            to: "test@example.com".to_string(),
            subject: "Subject".to_string(),
            html: "<p>Body</p>".to_string(),
            retries: 2,
            order_id: None,
            template_name: None,
        };

        let cloned = job.clone();
        assert_eq!(job.to, cloned.to);
        assert_eq!(job.subject, cloned.subject);
        assert_eq!(job.html, cloned.html);
        assert_eq!(job.retries, cloned.retries);
    }

    #[test]
    fn email_job_debug_format() {
        let job = EmailJob {
            outbox_id: None,
            to: "test@example.com".to_string(),
            subject: "Subject".to_string(),
            html: "<p>Body</p>".to_string(),
            retries: 1,
            order_id: None,
            template_name: None,
        };

        let debug = format!("{job:?}");
        assert!(debug.contains("EmailJob"));
        assert!(debug.contains("test@example.com"));
    }

    #[test]
    fn max_retries_constant() {
        assert_eq!(MAX_RETRIES, 3);
    }

    #[test]
    fn retry_base_delay_constant() {
        assert_eq!(RETRY_BASE_DELAY, Duration::from_secs(2));
    }

    #[test]
    fn queue_capacity_constant() {
        assert_eq!(QUEUE_CAPACITY, 256);
    }

    #[test]
    fn email_queue_new_creates_channel() {
        // We can't create an EmailClient without a real API key,
        // but we can verify the flume channel construction works
        let (tx, rx) = flume::bounded::<EmailJob>(QUEUE_CAPACITY);
        assert_eq!(tx.capacity(), Some(QUEUE_CAPACITY));
        assert!(rx.is_empty()); // nothing sent yet
    }

    #[test]
    fn email_job_json_field_names() {
        let job = EmailJob {
            outbox_id: None,
            to: "a@b.com".to_string(),
            subject: "Test".to_string(),
            html: "<p>Hi</p>".to_string(),
            retries: 0,
            order_id: None,
            template_name: None,
        };

        let json = serde_json::to_value(&job).unwrap();
        assert!(json.get("to").is_some());
        assert!(json.get("subject").is_some());
        assert!(json.get("html").is_some());
        assert!(json.get("retries").is_some());
    }
}
