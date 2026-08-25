#![cfg_attr(
    test,
    allow(clippy::significant_drop_tightening, clippy::duration_suboptimal_units)
)]
//! Durable background writer for the email audit log.
//!
//! Consumes [`EmailLogEvent`]s from the channel attached to
//! [`ecom_email::EmailClient::with_logging`](ecom_email::EmailClient::with_logging)
//! and persists them to the `email_log` table.
//!
//! Guarantees:
//!
//! - **Transient DB outages do not lose rows.** Failed flushes are retained
//!   in a bounded pending buffer and retried with exponential backoff.
//! - **Memory is bounded.** When the pending buffer is full, the *oldest*
//!   entry is dropped with an `error!` log — the email itself was already
//!   sent, only its audit row is lost, and the loss is loud.
//! - **Small crash window.** Entries are flushed at most `flush_interval`
//!   after receipt, so an abrupt process kill loses at most that window.
//!   Graceful channel close always flushes first.
//! - **Failures are observable.** Every failed retry logs the pending depth
//!   and consecutive-failure count, so a stalled database is visible in
//!   service logs within one flush interval.

use std::collections::VecDeque;
use std::time::Duration;

use ecom_db::repositories::email_log_repo::{EmailLogRepo, InsertEmailLog};
use ecom_email::client::EmailLogEvent;
use sqlx::PgPool;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, MissedTickBehavior, interval};

/// Tunables for [`run`] / [`spawn`].
#[derive(Debug, Clone)]
pub struct EmailLogWriterConfig {
    /// How often pending entries are flushed to the database.
    pub flush_interval: Duration,
    /// Maximum buffered entries; beyond this the oldest is dropped.
    pub max_pending: usize,
    /// Maximum rows per INSERT statement.
    pub max_batch: usize,
    /// Upper bound on retry backoff during database failures.
    pub max_backoff: Duration,
}

impl Default for EmailLogWriterConfig {
    fn default() -> Self {
        Self {
            flush_interval: Duration::from_secs(1),
            max_pending: 500,
            max_batch: 50,
            max_backoff: Duration::from_secs(32),
        }
    }
}

/// Counters reported when the writer stops.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriterStats {
    /// Rows successfully written to the database.
    pub written: usize,
    /// Rows dropped because the pending buffer overflowed.
    pub dropped: usize,
}

/// Persistence boundary so [`run`] is unit-testable without Postgres.
pub trait EmailLogSink: Send + Sync + 'static {
    /// Persist a batch atomically: on failure, nothing is written.
    fn persist_batch(
        &self,
        batch: Vec<InsertEmailLog>,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
}

impl EmailLogSink for EmailLogRepo {
    async fn persist_batch(&self, batch: Vec<InsertEmailLog>) -> Result<(), sqlx::Error> {
        Self::insert_batch(self, batch).await
    }
}

/// Spawn the writer on the tokio runtime and return its handle.
pub fn spawn(
    pool: PgPool,
    rx: UnboundedReceiver<EmailLogEvent>,
    config: EmailLogWriterConfig,
) -> tokio::task::JoinHandle<WriterStats> {
    tokio::spawn(run(rx, EmailLogRepo::new(pool), config))
}

/// Consume events until the channel closes, persisting them durably.
pub async fn run<S: EmailLogSink>(
    mut rx: UnboundedReceiver<EmailLogEvent>,
    sink: S,
    config: EmailLogWriterConfig,
) -> WriterStats {
    let mut pending: VecDeque<InsertEmailLog> = VecDeque::new();
    let mut stats = WriterStats::default();
    let mut consecutive_failures: u32 = 0;
    let mut next_allowed = Instant::now();
    let mut tick = interval(config.flush_interval);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            event = rx.recv() => if let Some(event) = event {
                    if pending.len() >= config.max_pending {
                        pending.pop_front();
                        stats.dropped += 1;
                        tracing::error!(
                            dropped_total = stats.dropped,
                            capacity = config.max_pending,
                            "email_log buffer overflow: dropped oldest pending audit row \
                             (the email itself was already sent)"
                        );
                    }
                    pending.push_back(to_row(event));
                } else {
                    drain_on_shutdown(&sink, &mut pending, config.max_batch, &mut stats).await;
                    tracing::info!(
                        written = stats.written,
                        dropped = stats.dropped,
                        "email log writer stopped"
                    );
                    return stats;
                },
            _ = tick.tick() => {
                if pending.is_empty() || Instant::now() < next_allowed {
                    continue;
                }
                match flush_chunk(&sink, &mut pending, config.max_batch).await {
                    Ok(count) => {
                        stats.written += count;
                        consecutive_failures = 0;
                    }
                    Err((chunk, error)) => {
                        for entry in into_iter_rev(chunk) {
                            pending.push_front(entry);
                        }
                        consecutive_failures = consecutive_failures.saturating_add(1);
                        let backoff = backoff_for(consecutive_failures, config.max_backoff);
                        next_allowed = Instant::now() + backoff;
                        tracing::warn!(
                            pending = pending.len(),
                            consecutive_failures,
                            backoff_secs = backoff.as_secs(),
                            error = %error,
                            "email_log flush failed; entries retained for retry"
                        );
                    }
                }
            }
        }
    }
}

/// Flush one batch; on failure return the chunk for re-queuing.
async fn flush_chunk<S: EmailLogSink>(
    sink: &S,
    pending: &mut VecDeque<InsertEmailLog>,
    max_batch: usize,
) -> Result<usize, (Vec<InsertEmailLog>, sqlx::Error)> {
    let take = pending.len().min(max_batch);
    let chunk: Vec<InsertEmailLog> = pending.drain(..take).collect();
    match sink.persist_batch(chunk.clone()).await {
        Ok(()) => Ok(chunk.len()),
        Err(error) => Err((chunk, error)),
    }
}

/// Best-effort flush of everything pending before the writer exits.
async fn drain_on_shutdown<S: EmailLogSink>(
    sink: &S,
    pending: &mut VecDeque<InsertEmailLog>,
    max_batch: usize,
    stats: &mut WriterStats,
) {
    while !pending.is_empty() {
        match flush_chunk(sink, pending, max_batch).await {
            Ok(count) => stats.written += count,
            Err((chunk, error)) => {
                for entry in into_iter_rev(chunk) {
                    pending.push_front(entry);
                }
                tracing::error!(
                    remaining = pending.len(),
                    error = %error,
                    "email_log writer stopping with unflushed audit rows; \
                     they are lost (the emails themselves were sent)"
                );
                return;
            }
        }
    }
}

#[must_use]
fn backoff_for(failures: u32, max_backoff: Duration) -> Duration {
    let secs = 1_u64 << failures.min(5);
    Duration::from_secs(secs).min(max_backoff)
}

#[must_use]
fn to_row(event: EmailLogEvent) -> InsertEmailLog {
    let metadata = event
        .bcc
        .as_ref()
        .map(|bcc| serde_json::json!({ "bcc": bcc }));
    InsertEmailLog {
        message_id: event.message_id,
        template_name: event.template_name,
        recipient: event.recipient,
        subject: event.subject,
        order_id: event.order_id,
        status: event.status,
        error_message: event.error_message,
        metadata,
        html_body: Some(event.html_body),
    }
}

/// Helper so re-queuing reads cleanly at both call sites.
fn into_iter_rev(chunk: Vec<InsertEmailLog>) -> impl DoubleEndedIterator<Item = InsertEmailLog> {
    chunk.into_iter().rev()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex, PoisonError};
    use tokio::sync::mpsc::unbounded_channel;

    #[derive(Default)]
    struct MockState {
        calls: usize,
        rows: usize,
        fail_first: usize,
        received: Vec<InsertEmailLog>,
    }

    #[derive(Clone, Default)]
    struct MockSink {
        state: Arc<Mutex<MockState>>,
    }

    impl MockSink {
        fn failing_first(fail_first: usize) -> Self {
            Self {
                state: Arc::new(Mutex::new(MockState {
                    fail_first,
                    ..MockState::default()
                })),
            }
        }

        fn calls(&self) -> usize {
            self.state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .calls
        }

        fn rows(&self) -> usize {
            self.state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .rows
        }

        fn received(&self) -> Vec<InsertEmailLog> {
            self.state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .received
                .clone()
        }
    }

    impl EmailLogSink for MockSink {
        async fn persist_batch(&self, batch: Vec<InsertEmailLog>) -> Result<(), sqlx::Error> {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.calls += 1;
            if state.calls <= state.fail_first {
                return Err(sqlx::Error::Protocol("mock fail".into()));
            }
            state.rows += batch.len();
            state.received.extend(batch);
            Ok(())
        }
    }

    fn event(recipient: &str) -> EmailLogEvent {
        EmailLogEvent {
            message_id: None,
            template_name: "test".into(),
            recipient: recipient.into(),
            subject: "Test".into(),
            order_id: None,
            status: "sent".into(),
            error_message: None,
            html_body: "<p>x</p>".into(),
            bcc: Some(vec!["bcc@example.com".into()]),
        }
    }

    #[tokio::test]
    async fn flushes_and_drains_on_shutdown() {
        let (tx, rx) = unbounded_channel();
        let sink = MockSink::default();
        let handle = tokio::spawn(run(rx, sink.clone(), EmailLogWriterConfig::default()));
        tx.send(event("a@example.com")).unwrap();
        tx.send(event("b@example.com")).unwrap();
        tx.send(event("c@example.com")).unwrap();
        drop(tx);

        let stats = handle.await.unwrap();

        assert_eq!(stats.written, 3);
        assert_eq!(stats.dropped, 0);
        assert_eq!(sink.rows(), 3);
        assert!(
            sink.received().iter().all(|row| row.metadata.is_some()),
            "bcc must land in the metadata column"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn retains_and_retries_after_failure() {
        let (tx, rx) = unbounded_channel();
        let sink = MockSink::failing_first(1);
        let config = EmailLogWriterConfig {
            flush_interval: Duration::from_millis(10),
            max_backoff: Duration::from_millis(40),
            ..EmailLogWriterConfig::default()
        };
        let handle = tokio::spawn(run(rx, sink.clone(), config));
        tx.send(event("a@example.com")).unwrap();

        // First attempt fails; the backoff gate must hold off retries.
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(sink.calls(), 1, "backoff gate must block early retries");
        assert_eq!(sink.rows(), 0, "failed rows must be retained, not lost");

        // Past the backoff, the retained row is written.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(sink.calls() >= 2, "retry must eventually happen");
        assert_eq!(sink.rows(), 1);

        drop(tx);
        let stats = handle.await.unwrap();
        assert_eq!(stats.written, 1);
        assert_eq!(stats.dropped, 0);
    }

    #[tokio::test]
    async fn drops_oldest_when_buffer_full() {
        let (tx, rx) = unbounded_channel();
        let sink = MockSink::failing_first(usize::MAX);
        let config = EmailLogWriterConfig {
            max_pending: 2,
            flush_interval: Duration::from_secs(3600), // test default
            ..EmailLogWriterConfig::default()
        };
        let handle = tokio::spawn(run(rx, sink.clone(), config));
        for name in ["a", "b", "c", "d"] {
            tx.send(event(name)).unwrap();
        }
        drop(tx);

        let stats = handle.await.unwrap();

        assert_eq!(
            stats.dropped, 2,
            "capacity 2 with 4 events drops the 2 oldest"
        );
        assert_eq!(stats.written, 0);
    }

    #[test]
    fn backoff_grows_then_caps() {
        let max = Duration::from_secs(32);
        assert_eq!(backoff_for(1, max), Duration::from_secs(2));
        assert_eq!(backoff_for(3, max), Duration::from_secs(8));
        assert_eq!(backoff_for(5, max), max);
        assert_eq!(backoff_for(50, max), max);
        assert_eq!(
            backoff_for(5, Duration::from_secs(5)),
            Duration::from_secs(5)
        );
    }
}
