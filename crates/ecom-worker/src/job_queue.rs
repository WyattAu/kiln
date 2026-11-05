//! Redis-backed job queue with retry logic and dead letter queue.
//!
//! Jobs are serialized to JSON, enqueued with `LPUSH`, and tracked in
//! an in-flight sorted set while being processed. Successful processing
//! is confirmed with [`JobQueue::ack_job`]; a crashed worker leaves the
//! job in-flight and [`JobQueue::reclaim_stale`] re-enqueues it after a
//! visibility timeout. Failed jobs move through a retry zset scored by
//! `retry_at` and are promoted back to the queue atomically via Lua.
//!
//! Delivery semantics: **at-least-once** once a job is registered
//! in-flight. A crash in the sub-millisecond window between the
//! `BRPOP` and the in-flight `ZADD` loses that job; consumers must be
//! idempotent (the engine's DB-backed state machines already are).
//! Call [`JobQueue::reclaim_stale`] periodically to recover jobs from
//! dead workers.

use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use deadpool_redis::Pool;
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Maximum number of retries before a job moves to the dead letter queue.
const MAX_RETRIES: u32 = 3;

/// Base delay for exponential backoff (`2^retry_count` seconds).
const RETRY_BASE_DELAY: Duration = Duration::from_secs(2);

/// Redis key for the main job queue.
const QUEUE_KEY: &str = "kp:jobs:queue";

/// Redis key for the dead letter queue.
const DEAD_LETTER_KEY: &str = "kp:jobs:dead_letter";

/// Redis key for delayed retry jobs (sorted set scored by `retry_at` timestamp).
const RETRY_KEY: &str = "kp:jobs:retry";

/// Redis key for jobs currently being processed (sorted set scored by
/// dequeue timestamp — enables visibility-timeout recovery).
const INFLIGHT_KEY: &str = "kp:jobs:inflight";

/// Page size for draining the retry/in-flight zsets. Bounds the number
/// of job JSON payloads held in memory at once during a backlog spike
/// (e.g. a mass email failure dumping thousands of jobs into retry).
const ZSET_PROMOTE_PAGE_SIZE: usize = 200;

/// Atomically move a member from a source zset to a destination list,
/// but only if the member is still present in the source.
///
/// `KEYS[1]` = source zset, `KEYS[2]` = destination list, `ARGV[1]` = member.
/// Returns 1 on success, 0 if another worker already claimed the member.
const PROMOTE_TO_LIST: &str = r"
if redis.call('ZREM', KEYS[1], ARGV[1]) == 1 then
  redis.call('LPUSH', KEYS[2], ARGV[1])
  return 1
end
return 0
";

/// Atomically move a member from a source zset to a destination zset
/// (scored by `ARGV[3]`, re-serialized as `ARGV[2]`), but only if the
/// original member (`ARGV[1]`) is still present in the source.
const PROMOTE_TO_ZSET: &str = r"
if redis.call('ZREM', KEYS[1], ARGV[1]) == 1 then
  redis.call('ZADD', KEYS[2], ARGV[3], ARGV[2])
  return 1
end
return 0
";

/// A job to be processed by a worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    /// Unique job identifier (UUID v7 for time-ordered uniqueness).
    pub id: Uuid,
    /// Type of job (e.g., `send_email`, `poll_payment`, `data_retention`, `generate_report`).
    pub job_type: String,
    /// JSON payload containing job-specific data.
    pub payload: serde_json::Value,
    /// When the job was created.
    pub created_at: DateTime<Utc>,
    /// Number of previous processing attempts.
    pub retry_count: u32,
    /// When a worker dequeued this job (set by [`JobQueue::dequeue_job`];
    /// used by [`JobQueue::reclaim_stale`] for visibility-timeout recovery).
    #[serde(default)]
    pub dequeued_at: Option<DateTime<Utc>>,
}

/// Supported job types.
pub mod job_types {
    /// Send an email notification.
    pub const SEND_EMAIL: &str = "send_email";
    /// Poll a pending payment for confirmations.
    pub const POLL_PAYMENT: &str = "poll_payment";
    /// Run data retention cleanup.
    pub const DATA_RETENTION: &str = "data_retention";
    /// Generate a report.
    pub const GENERATE_REPORT: &str = "generate_report";
}

/// A Redis-backed job queue providing at-least-once delivery for
/// idempotent consumers.
#[derive(Clone)]
pub struct JobQueue {
    pool: Pool,
    /// Prefixed onto every Redis key. Empty in production: keys are then
    /// exactly the module constants. Test suites set a unique prefix per
    /// process so parallel runs (multiple agents, multiple nextest
    /// invocations) never share queue state through a live Redis.
    key_prefix: String,
}

impl JobQueue {
    /// Create a new job queue from an existing Redis connection pool.
    ///
    /// Keys are the canonical module constants (`kp:jobs:*`).
    #[must_use]
    pub const fn new(pool: Pool) -> Self {
        Self {
            pool,
            key_prefix: String::new(),
        }
    }

    /// Scope this queue's keys under `prefix`, for test isolation or
    /// multi-tenant queue separation. Production code uses [`Self::new`].
    #[must_use]
    pub fn with_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.key_prefix = prefix.into();
        self
    }

    fn queue_key(&self) -> String {
        format!("{}{QUEUE_KEY}", self.key_prefix)
    }

    fn dead_letter_key(&self) -> String {
        format!("{}{DEAD_LETTER_KEY}", self.key_prefix)
    }

    fn retry_key(&self) -> String {
        format!("{}{RETRY_KEY}", self.key_prefix)
    }

    fn inflight_key(&self) -> String {
        format!("{}{INFLIGHT_KEY}", self.key_prefix)
    }

    /// Create a job queue by connecting to Redis at the given URL.
    ///
    /// # Errors
    ///
    /// Returns an error if the Redis connection pool cannot be created.
    pub async fn from_url(redis_url: &str) -> Result<Self> {
        let cfg = deadpool_redis::Config::from_url(redis_url);
        let pool = cfg
            .create_pool(Some(deadpool_redis::Runtime::Tokio1))
            .context("Failed to create Redis connection pool")?;
        // Verify connectivity
        let mut conn = pool.get().await.context("Failed to get Redis connection")?;
        redis::cmd("PING")
            .query_async::<()>(&mut conn)
            .await
            .context("Redis PING failed")?;
        tracing::info!("Redis job queue connected");
        Ok(Self::new(pool))
    }

    /// Enqueue a job for background processing.
    ///
    /// Serializes the job to JSON and pushes it onto the Redis list.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization or Redis communication fails.
    pub async fn enqueue_job(&self, job_type: &str, payload: serde_json::Value) -> Result<Uuid> {
        let job = Job {
            id: Uuid::now_v7(),
            job_type: job_type.to_string(),
            payload,
            created_at: Utc::now(),
            retry_count: 0,
            dequeued_at: None,
        };

        let json = serde_json::to_string(&job).context("Failed to serialize job")?;
        let mut conn = self
            .pool
            .get()
            .await
            .context("Failed to get Redis connection")?;
        conn.lpush::<_, _, ()>(self.queue_key(), &json)
            .await
            .context("Failed to enqueue job")?;

        tracing::info!(
            job_id = %job.id,
            job_type = %job.job_type,
            "Job enqueued"
        );

        Ok(job.id)
    }

    /// Dequeue the next job from the queue.
    ///
    /// Blocks for up to 5 seconds waiting for a job to become available.
    /// Returns `None` if the timeout expires. The popped job is
    /// immediately registered in the in-flight zset; the caller MUST
    /// eventually either [`ack_job`](Self::ack_job) it on success or
    /// [`retry_job`](Self::retry_job) it on failure, otherwise it stays
    /// in-flight until reclaimed by [`reclaim_stale`](Self::reclaim_stale).
    ///
    /// # Errors
    ///
    /// Returns an error if Redis communication fails.
    #[allow(clippy::cast_precision_loss)]
    pub async fn dequeue_job(&self) -> Result<Option<Job>> {
        let mut conn = self
            .pool
            .get()
            .await
            .context("Failed to get Redis connection")?;

        // First check for retry jobs that are now due
        self.process_retry_queue(&mut conn).await?;

        // BRPOP blocks for up to 5 seconds
        let result: Option<(String, String)> = conn
            .brpop(self.queue_key(), 5.0)
            .await
            .context("Failed to dequeue job")?;

        let Some((_key, json)) = result else {
            return Ok(None);
        };
        let mut job: Job = serde_json::from_str(&json).context("Failed to deserialize job")?;

        // Register in-flight with the dequeue timestamp as score. There is
        // a sub-millisecond crash window between the BRPOP above and this
        // ZADD — documented in the module docs; consumers must be
        // idempotent.
        let now = Utc::now();
        job.dequeued_at = Some(now);
        let inflight_json = serde_json::to_string(&job).context("Failed to serialize job")?;
        conn.zadd::<_, _, _, ()>(
            self.inflight_key(),
            &inflight_json,
            now.timestamp_millis() as f64,
        )
        .await
        .context("Failed to register job as in-flight")?;

        Ok(Some(job))
    }

    /// Acknowledge successful job completion.
    ///
    /// Removes the job from the in-flight zset. The exact [`Job`]
    /// returned by [`dequeue_job`](Self::dequeue_job) must be passed so
    /// the serialized member matches byte-for-byte.
    ///
    /// # Errors
    ///
    /// Returns an error if Redis communication fails.
    pub async fn ack_job(&self, job: &Job) -> Result<()> {
        let json = serde_json::to_string(job).context("Failed to serialize job")?;
        let mut conn = self
            .pool
            .get()
            .await
            .context("Failed to get Redis connection")?;
        conn.zrem::<_, _, ()>(self.inflight_key(), json.as_str())
            .await
            .context("Failed to acknowledge job")?;
        tracing::debug!(job_id = %job.id, "Job acknowledged");
        Ok(())
    }

    /// Re-enqueue a failed job with exponential backoff.
    ///
    /// Atomically moves the job from the in-flight zset to the retry
    /// zset scored by `retry_at`; if the job has exhausted its retries
    /// it is moved to the dead letter queue instead. The Lua guard
    /// ensures a job already reclaimed by another worker is not
    /// duplicated.
    ///
    /// # Errors
    ///
    /// Returns an error if Redis communication fails.
    #[allow(clippy::cast_possible_wrap, clippy::cast_precision_loss)]
    pub async fn retry_job(&self, job: &Job) -> Result<()> {
        let json = serde_json::to_string(job).context("Failed to serialize job")?;
        let mut conn = self
            .pool
            .get()
            .await
            .context("Failed to get Redis connection")?;

        if job.retry_count >= MAX_RETRIES {
            // Atomically move in-flight -> dead letter. The Lua guard
            // prevents a duplicate if another worker already reclaimed
            // the job.
            redis::Script::new(PROMOTE_TO_LIST)
                .key(self.inflight_key())
                .key(self.dead_letter_key())
                .arg(json.as_str())
                .invoke_async::<i32>(&mut conn)
                .await
                .context("Failed to move job to dead letter queue")?;
            tracing::error!(
                job_id = %job.id,
                job_type = job.job_type,
                retry_count = job.retry_count,
                "Job moved to dead letter queue after max retries"
            );
            return Ok(());
        }

        let delay_secs = RETRY_BASE_DELAY.as_secs() * 2u64.pow(job.retry_count);
        let retry_at = Utc::now() + chrono::Duration::seconds(delay_secs as i64);
        let retry_timestamp = retry_at.timestamp_millis() as f64;

        let retried_job = Job {
            retry_count: job.retry_count + 1,
            dequeued_at: None,
            ..job.clone()
        };

        let retried_json =
            serde_json::to_string(&retried_job).context("Failed to serialize retried job")?;

        // Atomically move in-flight -> retry zset (scored by retry_at).
        redis::Script::new(PROMOTE_TO_ZSET)
            .key(self.inflight_key())
            .key(self.retry_key())
            .arg(json.as_str())
            .arg(retried_json.as_str())
            .arg(retry_timestamp)
            .invoke_async::<i32>(&mut conn)
            .await
            .context("Failed to schedule job retry")?;

        tracing::info!(
            job_id = %job.id,
            job_type = %job.job_type,
            retry_count = retried_job.retry_count,
            delay_secs,
            "Job scheduled for retry"
        );

        Ok(())
    }

    /// Get the number of jobs waiting in the main queue.
    ///
    /// # Errors
    ///
    /// Returns an error if Redis communication fails.
    pub async fn queue_length(&self) -> Result<usize> {
        let mut conn = self
            .pool
            .get()
            .await
            .context("Failed to get Redis connection")?;
        let len: usize = conn
            .llen(self.queue_key())
            .await
            .context("Failed to get queue length")?;
        Ok(len)
    }

    /// Get the number of jobs in the dead letter queue.
    ///
    /// # Errors
    ///
    /// Returns an error if Redis communication fails.
    pub async fn dead_letter_length(&self) -> Result<usize> {
        let mut conn = self
            .pool
            .get()
            .await
            .context("Failed to get Redis connection")?;
        let len: usize = conn
            .llen(self.dead_letter_key())
            .await
            .context("Failed to get DLQ length")?;
        Ok(len)
    }

    /// Re-enqueue jobs whose worker died mid-processing.
    ///
    /// A job is reclaimed when it has been in-flight longer than
    /// `visibility` (the worker's presumed maximum processing time).
    /// The Lua guard ensures a job that was acked or retried in the
    /// meantime is not duplicated. Returns the number of reclaimed jobs.
    ///
    /// Stale jobs are drained in pages of [`ZSET_PROMOTE_PAGE_SIZE`]: a
    /// mass worker crash must not materialize every in-flight JSON
    /// payload in memory at once. Each promotion removes the member from
    /// the zset (atomically, via Lua), so the next page continues where
    /// this one ended, and a short or empty page ends the loop.
    ///
    /// # Errors
    ///
    /// Returns an error if Redis communication or the duration
    /// conversion fails.
    #[allow(clippy::cast_precision_loss)]
    pub async fn reclaim_stale(&self, visibility: Duration) -> Result<usize> {
        let visibility =
            chrono::Duration::from_std(visibility).context("visibility timeout out of range")?;
        let cutoff_ms = (Utc::now() - visibility).timestamp_millis() as f64;

        let mut conn = self
            .pool
            .get()
            .await
            .context("Failed to get Redis connection")?;

        let mut reclaimed = 0usize;
        let mut scanned = 0usize;
        loop {
            let page: Vec<String> = redis::cmd("ZRANGEBYSCORE")
                .arg(self.inflight_key())
                .arg(0.0)
                .arg(cutoff_ms)
                .arg("LIMIT")
                .arg(0i64)
                .arg(ZSET_PROMOTE_PAGE_SIZE)
                .query_async::<Vec<String>>(&mut conn)
                .await
                .context("Failed to scan in-flight jobs")?;

            if page.is_empty() {
                break;
            }

            for json in &page {
                let moved: i32 = redis::Script::new(PROMOTE_TO_LIST)
                    .key(self.inflight_key())
                    .key(self.queue_key())
                    .arg(json.as_str())
                    .invoke_async(&mut conn)
                    .await
                    .context("Failed to reclaim stale job")?;
                reclaimed += usize::try_from(moved).unwrap_or(0);
            }

            scanned += page.len();

            if page.len() < ZSET_PROMOTE_PAGE_SIZE {
                break;
            }
        }

        if reclaimed > 0 {
            tracing::warn!(
                reclaimed,
                scanned,
                "Reclaimed stale in-flight jobs (worker presumed dead)"
            );
        }
        Ok(reclaimed)
    }

    /// Process the retry sorted set, moving due jobs back to the main queue.
    ///
    /// Due retries are drained in pages of [`ZSET_PROMOTE_PAGE_SIZE`]
    /// (same bounding rationale as [`Self::reclaim_stale`]): this runs on
    /// every dequeue, so a big backlog must not be loaded into memory or
    /// promote each job with its own round-trip.
    #[allow(clippy::cast_precision_loss)]
    async fn process_retry_queue(&self, conn: &mut deadpool_redis::Connection) -> Result<()> {
        let now = Utc::now().timestamp_millis() as f64;

        let mut promoted = 0usize;
        loop {
            // Get due jobs where score (retry_at) <= now, bounded to a page.
            let page: Vec<String> = redis::cmd("ZRANGEBYSCORE")
                .arg(self.retry_key())
                .arg(0.0)
                .arg(now)
                .arg("LIMIT")
                .arg(0i64)
                .arg(ZSET_PROMOTE_PAGE_SIZE)
                .query_async::<Vec<String>>(conn)
                .await
                .context("Failed to check retry queue")?;

            if page.is_empty() {
                break;
            }

            for json in &page {
                // Atomic ZREM+LPUSH: two racing consumers can neither
                // duplicate nor drop the job (the old three-round-trip
                // version could do both).
                let _moved: i32 = redis::Script::new(PROMOTE_TO_LIST)
                    .key(self.retry_key())
                    .key(self.queue_key())
                    .arg(json.as_str())
                    .invoke_async(conn)
                    .await
                    .context("Failed to promote retry job to main queue")?;
            }

            promoted += page.len();

            if page.len() < ZSET_PROMOTE_PAGE_SIZE {
                break;
            }
        }

        if promoted > 0 {
            tracing::debug!(count = promoted, "Moved retry jobs back to main queue");
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper to create a test Redis pool from env or skip.
    async fn test_pool() -> Option<Pool> {
        let url =
            std::env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".to_string());
        let cfg = deadpool_redis::Config::from_url(&url);
        let pool = cfg
            .create_pool(Some(deadpool_redis::Runtime::Tokio1))
            .ok()?;
        // Verify connectivity
        let mut conn = pool.get().await.ok()?;
        redis::cmd("PING").query_async::<()>(&mut conn).await.ok()?;
        Some(pool)
    }

    #[tokio::test]
    async fn job_serialization_roundtrip() {
        let job = Job {
            id: Uuid::now_v7(),
            job_type: job_types::SEND_EMAIL.to_string(),
            payload: serde_json::json!({"to": "test@example.com", "subject": "Hello"}),
            created_at: Utc::now(),
            retry_count: 0,
            dequeued_at: None,
        };

        let json = serde_json::to_string(&job).unwrap();
        let deserialized: Job = serde_json::from_str(&json).unwrap();

        assert_eq!(job.id, deserialized.id);
        assert_eq!(job.job_type, deserialized.job_type);
        assert_eq!(job.retry_count, deserialized.retry_count);
        assert_eq!(job.payload, deserialized.payload);
        assert_eq!(job.dequeued_at, deserialized.dequeued_at);
    }

    #[tokio::test]
    async fn dequeue_sets_dequeued_at_and_ack_cleans_up() {
        let Some(pool) = test_pool().await else {
            eprintln!("Redis not available, skipping integration test");
            return;
        };

        let queue =
            JobQueue::new(pool).with_key_prefix(format!("jq:{}:dequeue:", std::process::id()));
        let job_id = queue
            .enqueue_job(job_types::SEND_EMAIL, serde_json::json!({"test": true}))
            .await
            .unwrap();

        let dequeued = queue.dequeue_job().await.unwrap();
        let job = dequeued.expect("job should be dequeued");
        assert_eq!(job.id, job_id);
        assert!(
            job.dequeued_at.is_some(),
            "dequeue must stamp dequeued_at for visibility tracking"
        );

        // Ack must clear the in-flight entry (idempotently).
        queue.ack_job(&job).await.unwrap();
        queue.ack_job(&job).await.unwrap();
    }

    #[tokio::test]
    async fn reclaim_stale_recovers_unacked_jobs() {
        let Some(pool) = test_pool().await else {
            eprintln!("Redis not available, skipping integration test");
            return;
        };

        let prefix = format!("jq:{}:reclaim:", std::process::id());
        let queue = JobQueue::new(pool.clone()).with_key_prefix(prefix.clone());
        // Simulate a worker that died mid-processing: a job sits in the
        // in-flight zset with an ancient score and is never acked.
        let mut conn = pool.get().await.unwrap();
        redis::AsyncCommands::zadd::<_, _, _, ()>(
            &mut conn,
            format!("{prefix}{INFLIGHT_KEY}"),
            r#"{"id":"00000000-0000-7000-8000-000000000000","job_type":"send_email","payload":{},"created_at":"2020-01-01T00:00:00Z","retry_count":0,"dequeued_at":"2020-01-01T00:00:00Z"}"#,
            1.0,
        )
        .await
        .unwrap();
        drop(conn);

        let before = queue.queue_length().await.unwrap();
        let reclaimed = queue.reclaim_stale(Duration::from_mins(1)).await.unwrap();
        assert_eq!(reclaimed, 1, "the stale in-flight job should be reclaimed");
        assert_eq!(
            queue.queue_length().await.unwrap(),
            before + 1,
            "reclaimed job must be back on the main queue"
        );
    }

    #[tokio::test]
    async fn retry_moves_to_dlq_after_max() {
        let Some(pool) = test_pool().await else {
            eprintln!("Redis not available, skipping integration test");
            return;
        };

        let prefix = format!("jq:{}:retry_dlq:", std::process::id());
        let queue = JobQueue::new(pool.clone()).with_key_prefix(prefix.clone());
        let _id = queue
            .enqueue_job(job_types::SEND_EMAIL, serde_json::json!({}))
            .await
            .unwrap();

        // Walk the REAL protocol to reach the DLQ branch: each failed
        // attempt goes in-flight -> retry zset (retry_job), the scheduled
        // promotion consumer pops the zset back onto the queue, and the
        // next dequeue carries retry_count + 1. The old test mutated
        // retry_count on the dequeued job instead; the scripts match
        // in-flight members by exact serialized value, so a mutated job
        // can never ZREM-match and the DLQ branch was unreachable through
        // that door. Passing the job unmutated (as real workers do) is the
        // contract the scripts are built on.
        let retry_zset = format!("{prefix}{RETRY_KEY}");
        let main_queue = format!("{prefix}{QUEUE_KEY}");
        let mut conn = pool.get().await.unwrap();
        let mut job;
        loop {
            job = queue
                .dequeue_job()
                .await
                .unwrap()
                .expect("job must be dequeued");
            if job.retry_count >= MAX_RETRIES {
                break;
            }
            queue.retry_job(&job).await.expect("retry must schedule");
            let promoted: Vec<(String, f64)> =
                redis::AsyncCommands::zpopmin(&mut conn, &retry_zset, 1)
                    .await
                    .unwrap();
            let Some((json, _)) = promoted.first() else {
                panic!("retry zset must hold the scheduled job");
            };
            redis::AsyncCommands::lpush::<_, _, ()>(&mut conn, &main_queue, json)
                .await
                .unwrap();
        }
        drop(conn);

        let dlq_before = queue.dead_letter_length().await.unwrap();
        queue.retry_job(&job).await.unwrap();

        let dlq_after = queue.dead_letter_length().await.unwrap();
        assert_eq!(
            dlq_after,
            dlq_before + 1,
            "Job should be in dead letter queue"
        );
    }
}
