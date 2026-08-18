//! Distributed worker lock using Redis SETNX with automatic TTL.
//!
//! Each worker type acquires a lock before running its cycle. If the lock is
//! already held by another instance, the worker skips the cycle. The TTL ensures
//! automatic release if the holder crashes. This prevents duplicate processing
//! across multiple application replicas (e.g., duplicate subscription billing,
//! double stock release, duplicate emails).
//!
//! ## Failure semantics
//!
//! - Lock acquired → run the cycle, then release.
//! - Lock held by another instance → skip the cycle (coordination working).
//! - Redis unavailable/error → run anyway (fail-open). The binary only
//!   constructs a [`WorkerLock`] when Redis was reachable at startup, so a
//!   mid-flight Redis outage degrades to uncoordinated single-loop behaviour
//!   rather than halting all workers. Correctness for financial operations
//!   must come from database-level idempotency; this lock is an optimization.

use anyhow::Result;
use deadpool_redis::Pool;

/// Redis key prefix for worker locks.
const LOCK_PREFIX: &str = "kp:worker:lock:";

/// A distributed lock backed by Redis, used to ensure only one application
/// instance runs a specific worker at a time.
#[derive(Clone)]
pub struct WorkerLock {
    pool: Pool,
    instance_id: String,
}

impl WorkerLock {
    /// Create a new worker lock from an existing Redis connection pool.
    ///
    /// `instance_id` should uniquely identify this process (e.g., hostname + PID).
    #[must_use]
    pub const fn new(pool: Pool, instance_id: String) -> Self {
        Self { pool, instance_id }
    }

    /// Try to acquire the lock for a specific worker.
    ///
    /// Returns `Ok(true)` when this instance should run the cycle:
    /// - the lock was acquired, or
    /// - Redis errored (fail-open; see module docs).
    ///
    /// Returns `Ok(false)` only when another instance verifiably holds the
    /// lock (`SET ... NX` returned nil), meaning the caller should skip.
    pub async fn try_acquire(&self, worker_name: &str, ttl_secs: u64) -> Result<bool> {
        let key = format!("{LOCK_PREFIX}{worker_name}");
        let mut conn = match self.pool.get().await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(
                    worker = worker_name,
                    error = %e,
                    "Worker lock: Redis connection failed — failing open (running cycle)"
                );
                return Ok(true);
            }
        };

        // SET key value NX EX ttl → Some(true) when set, None when key exists.
        match redis::cmd("SET")
            .arg(&key)
            .arg(&self.instance_id)
            .arg("NX")
            .arg("EX")
            .arg(ttl_secs)
            .query_async::<Option<bool>>(&mut conn)
            .await
        {
            Ok(Some(true)) => {
                tracing::debug!(
                    worker = worker_name,
                    instance = %self.instance_id,
                    "Worker lock acquired"
                );
                Ok(true)
            }
            Ok(_) => {
                tracing::debug!(
                    worker = worker_name,
                    "Worker lock held by another instance — skipping"
                );
                Ok(false)
            }
            Err(e) => {
                tracing::warn!(
                    worker = worker_name,
                    error = %e,
                    "Worker lock: Redis command failed — failing open (running cycle)"
                );
                Ok(true)
            }
        }
    }

    /// Release the lock for a specific worker.
    ///
    /// Only releases if the current instance still holds the lock (prevents
    /// releasing a lock that was re-acquired by another instance after TTL
    /// expiry). Release errors are logged but not propagated (TTL is the
    /// safety net).
    pub async fn release(&self, worker_name: &str) {
        let key = format!("{LOCK_PREFIX}{worker_name}");
        let mut conn = match self.pool.get().await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(
                    worker = worker_name,
                    error = %e,
                    "Worker lock release: Redis connection failed"
                );
                return;
            }
        };

        // Lua script: only DEL if we still hold the lock
        let script = redis::Script::new(
            r"
            if redis.call('GET', KEYS[1]) == ARGV[1] then
                return redis.call('DEL', KEYS[1])
            else
                return 0
            end
            ",
        );

        if let Err(e) = script
            .key(&key)
            .arg(&self.instance_id)
            .invoke_async::<()>(&mut conn)
            .await
        {
            tracing::warn!(
                worker = worker_name,
                error = %e,
                "Worker lock release failed — TTL will expire it"
            );
        } else {
            tracing::debug!(
                worker = worker_name,
                instance = %self.instance_id,
                "Worker lock released"
            );
        }
    }

    /// Extend the lock TTL for a long-running worker cycle.
    ///
    /// Only extends if the current instance still holds the lock.
    /// Returns `true` if extended, `false` if the lock was lost or Redis
    /// is unreachable (callers should treat `false` as "stop side effects").
    pub async fn extend(&self, worker_name: &str, ttl_secs: u64) -> bool {
        let key = format!("{LOCK_PREFIX}{worker_name}");
        let mut conn = match self.pool.get().await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(
                    worker = worker_name,
                    error = %e,
                    "Worker lock extend: Redis connection failed"
                );
                return false;
            }
        };

        let script = redis::Script::new(
            r"
            if redis.call('GET', KEYS[1]) == ARGV[1] then
                return redis.call('EXPIRE', KEYS[1], ARGV[2])
            else
                return 0
            end
            ",
        );

        match script
            .key(&key)
            .arg(&self.instance_id)
            .arg(ttl_secs)
            .invoke_async::<i32>(&mut conn)
            .await
        {
            Ok(1) => true,
            Ok(_) => false,
            Err(e) => {
                tracing::warn!(
                    worker = worker_name,
                    error = %e,
                    "Worker lock extend failed"
                );
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_key_format() {
        // The key layout is part of the coordination contract between
        // instances; keep it stable.
        let expected = format!("{LOCK_PREFIX}payment_poller");
        assert_eq!(expected, "kp:worker:lock:payment_poller");
    }
}
