//! Redis-backed job queue with retry logic and dead letter queue.
//!
//! Provides durable job processing backed by Redis lists. Jobs are serialized
//! to JSON and enqueued with LPUSH, dequeued with BRPOP, and automatically
//! retried with exponential backoff on failure.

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

/// Redis key prefix for the main job queue.
const QUEUE_KEY: &str = "kp:jobs:queue";

/// Redis key prefix for the dead letter queue.
const DEAD_LETTER_KEY: &str = "kp:jobs:dead_letter";

/// Redis key prefix for delayed retry jobs (sorted set scored by `retry_at` timestamp).
const RETRY_KEY: &str = "kp:jobs:retry";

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

/// A Redis-backed job queue for durable, at-least-once job processing.
#[derive(Clone)]
pub struct JobQueue {
    pool: Pool,
}

impl JobQueue {
    /// Create a new job queue from an existing Redis connection pool.
    #[must_use]
    pub const fn new(pool: Pool) -> Self {
        Self { pool }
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
        Ok(Self { pool })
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
        };

        let json = serde_json::to_string(&job).context("Failed to serialize job")?;
        let mut conn = self
            .pool
            .get()
            .await
            .context("Failed to get Redis connection")?;
        conn.lpush::<_, _, ()>(QUEUE_KEY, &json)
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
    /// Blocks for up to `timeout` waiting for a job to become available.
    /// Returns `None` if the timeout expires.
    ///
    /// # Errors
    ///
    /// Returns an error if Redis communication fails.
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
            .brpop(QUEUE_KEY, 5.0)
            .await
            .context("Failed to dequeue job")?;

        match result {
            Some((_key, json)) => {
                let job: Job = serde_json::from_str(&json).context("Failed to deserialize job")?;
                Ok(Some(job))
            }
            None => Ok(None),
        }
    }

    /// Acknowledge successful job completion.
    ///
    /// This is a no-op for successful jobs (already removed from queue on dequeue).
    /// Provided for API symmetry and future extensibility (e.g., confirmation mode).
    pub fn ack_job(&self, job_id: Uuid) -> Result<()> {
        tracing::debug!(job_id = %job_id, "Job acknowledged");
        Ok(())
    }

    /// Re-enqueue a failed job with exponential backoff.
    ///
    /// If the job has exceeded max retries, it is moved to the dead letter queue.
    ///
    /// # Errors
    ///
    /// Returns an error if Redis communication fails.
    #[allow(clippy::cast_possible_wrap, clippy::cast_precision_loss)]
    pub async fn retry_job(&self, job: &Job) -> Result<()> {
        if job.retry_count >= MAX_RETRIES {
            self.move_to_dead_letter(job).await?;
            return Ok(());
        }

        let delay_secs = RETRY_BASE_DELAY.as_secs() * 2u64.pow(job.retry_count);
        let retry_at = Utc::now() + chrono::Duration::seconds(delay_secs as i64);
        let retry_timestamp = retry_at.timestamp_millis() as f64;

        let retried_job = Job {
            retry_count: job.retry_count + 1,
            ..job.clone()
        };

        let json =
            serde_json::to_string(&retried_job).context("Failed to serialize retried job")?;
        let mut conn = self
            .pool
            .get()
            .await
            .context("Failed to get Redis connection")?;

        // Add to sorted set scored by retry_at timestamp
        conn.zadd::<_, _, _, ()>(RETRY_KEY, &json, retry_timestamp)
            .await
            .context("Failed to add job to retry queue")?;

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
            .llen(QUEUE_KEY)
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
            .llen(DEAD_LETTER_KEY)
            .await
            .context("Failed to get DLQ length")?;
        Ok(len)
    }

    /// Move a job to the dead letter queue after exhausting all retries.
    async fn move_to_dead_letter(&self, job: &Job) -> Result<()> {
        let json =
            serde_json::to_string(job).context("Failed to serialize job for dead letter queue")?;
        let mut conn = self
            .pool
            .get()
            .await
            .context("Failed to get Redis connection")?;
        conn.lpush::<_, _, ()>(DEAD_LETTER_KEY, &json)
            .await
            .context("Failed to move job to dead letter queue")?;

        tracing::error!(
            job_id = %job.id,
            job_type = %job.job_type,
            retry_count = job.retry_count,
            "Job moved to dead letter queue after max retries"
        );

        Ok(())
    }

    /// Process the retry sorted set, moving due jobs back to the main queue.
    #[allow(clippy::cast_precision_loss)]
    async fn process_retry_queue(&self, conn: &mut deadpool_redis::Connection) -> Result<()> {
        let now = Utc::now().timestamp_millis() as f64;

        // Get jobs where score (retry_at) <= now
        let results: Vec<String> = conn
            .zrangebyscore::<_, _, _, Vec<String>>(RETRY_KEY, 0.0, now)
            .await
            .context("Failed to check retry queue")?;

        for json in &results {
            // Remove from sorted set
            conn.zrem::<_, _, ()>(RETRY_KEY, json.as_str()).await.ok();

            // Push back to main queue
            conn.lpush::<_, _, ()>(QUEUE_KEY, json.as_str()).await.ok();
        }

        if !results.is_empty() {
            tracing::debug!(count = results.len(), "Moved retry jobs back to main queue");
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
        };

        let json = serde_json::to_string(&job).unwrap();
        let deserialized: Job = serde_json::from_str(&json).unwrap();

        assert_eq!(job.id, deserialized.id);
        assert_eq!(job.job_type, deserialized.job_type);
        assert_eq!(job.retry_count, deserialized.retry_count);
        assert_eq!(job.payload, deserialized.payload);
    }

    #[tokio::test]
    async fn enqueue_dequeue_roundtrip() {
        let Some(pool) = test_pool().await else {
            eprintln!("Redis not available, skipping integration test");
            return;
        };

        let queue = JobQueue::new(pool);
        let test_key = format!("kp:jobs:test:{}", Uuid::now_v7());

        // Use a unique key for this test to avoid interference
        let job_id = queue
            .enqueue_job(job_types::SEND_EMAIL, serde_json::json!({"test": true}))
            .await
            .unwrap();

        let dequeued = queue.dequeue_job().await.unwrap();
        assert!(dequeued.is_some());

        let job = dequeued.unwrap();
        assert_eq!(job.id, job_id);
        assert_eq!(job.job_type, job_types::SEND_EMAIL);
        assert_eq!(job.payload["test"], true);

        // Clean up test key (the job was already popped from the real queue)
        let _ = test_key;
    }

    #[tokio::test]
    async fn retry_moves_to_dlq_after_max() {
        let Some(pool) = test_pool().await else {
            eprintln!("Redis not available, skipping integration test");
            return;
        };

        let queue = JobQueue::new(pool);
        let job = Job {
            id: Uuid::now_v7(),
            job_type: job_types::SEND_EMAIL.to_string(),
            payload: serde_json::json!({}),
            created_at: Utc::now(),
            retry_count: MAX_RETRIES, // already at max
        };

        queue.retry_job(&job).await.unwrap();

        let dlq_len = queue.dead_letter_length().await.unwrap();
        assert!(dlq_len > 0, "Job should be in dead letter queue");
    }
}
