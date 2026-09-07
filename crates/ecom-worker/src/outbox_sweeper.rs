//! Durable email outbox sweeper.
//!
//! `EmailSender::send_meta` writes every transactional email to
//! `notification_queue` before enqueueing to the in-process flume channel.
//! The flume consumer marks rows `sent`/`failed`. This sweeper re-sends
//! rows still `queued` after a grace window — recovering emails lost to a
//! process crash, deploy restart, or channel disconnect between the
//! paid-transition and the send.

use std::time::Duration;
use uuid::Uuid;

use crate::email_queue::EmailJob;
use crate::shutdown::Shutdown;
use ecom_email::EmailClient;

/// Sweeps orphaned outbox rows (see module docs).
pub struct OutboxSweeper {
    pool: sqlx::PgPool,
    tx: flume::Sender<EmailJob>,
    #[allow(dead_code)]
    client: EmailClient,
    /// Rows older than this (seconds) without a terminal status are
    /// considered orphaned by a dead in-process path.
    grace_secs: i64,
    max_attempts: i32,
}

impl OutboxSweeper {
    /// Create the sweeper.
    #[must_use]
    pub const fn new(pool: sqlx::PgPool, tx: flume::Sender<EmailJob>, client: EmailClient) -> Self {
        Self {
            pool,
            tx,
            client,
            grace_secs: 120,
            max_attempts: 6,
        }
    }

    /// Run forever, sweeping every 60s.
    pub async fn run(&self) {
        self.run_until(&Shutdown::new()).await;
    }

    /// Sweep until `shutdown` is signalled (honored between sweeps).
    pub async fn run_until(&self, shutdown: &Shutdown) {
        tracing::info!("Email outbox sweeper started (60s cycle)");
        loop {
            if let Err(e) = self.sweep().await {
                tracing::warn!(error = %e, "Outbox sweep failed");
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_mins(1)) => {},
                () = shutdown.cancelled() => {
                    tracing::info!("outbox sweeper draining on shutdown");
                    return;
                }
            }
        }
    }

    /// Atomically claim orphaned queued rows and re-enqueue them.
    async fn sweep(&self) -> anyhow::Result<usize> {
        let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
            r"UPDATE notification_queue
                 SET attempts = attempts + 1, last_attempt_at = now()
               WHERE id IN (
                     SELECT id FROM notification_queue
                      WHERE type = 'email'
                        AND status = 'queued'
                        AND created_at < now() - ($1 || ' seconds')::interval
                        AND attempts < $2
                      ORDER BY created_at ASC
                      LIMIT 50
                     FOR UPDATE SKIP LOCKED
               )
             RETURNING id, recipient, subject, body",
        )
        .bind(self.grace_secs.to_string())
        .bind(self.max_attempts)
        .fetch_all(&self.pool)
        .await?;

        if rows.is_empty() {
            return Ok(0);
        }
        let count = rows.len();
        tracing::warn!(count, "Outbox sweeper: re-enqueueing orphaned emails");

        for (id, recipient, subject, body) in rows {
            // Mark dead-letter once attempts are exhausted.
            if self.max_attempts <= 1 {
                let _ =
                    sqlx::query("UPDATE notification_queue SET status = 'failed' WHERE id = $1")
                        .bind(id)
                        .execute(&self.pool)
                        .await;
            }
            let _ = self.tx.try_send(EmailJob {
                outbox_id: Some(id),
                to: recipient,
                subject,
                html: body,
                order_id: None,
                template_name: None,
                retries: 0,
            });
        }
        Ok(count)
    }
}
