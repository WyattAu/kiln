//! Retry with exponential backoff and jitter for external API calls.
//!
//! Usage:
//! ```ignore
//! let result = retry::with_backoff(3, || async {
//!     client.post(url).send().await
//! }).await;
//! ```

use std::time::Duration;

/// Maximum delay between retries.
const MAX_DELAY: Duration = Duration::from_secs(5);

/// Initial delay before the first retry.
const INITIAL_DELAY: Duration = Duration::from_millis(100);

/// Trait for errors that can be classified as retryable.
pub trait IsRetryable {
    /// Should this error trigger a retry?
    fn is_retryable(&self) -> bool;
}

impl IsRetryable for reqwest::Error {
    fn is_retryable(&self) -> bool {
        self.is_timeout() || self.is_connect()
    }
}

/// Execute an async operation with exponential backoff retry.
///
/// - `max_attempts`: Total number of attempts (including the first).
/// - `operation`: The async closure to execute.
///
/// Returns `Ok(T)` on the first successful attempt, or `Err(E)` from the
/// last attempt if all retries are exhausted.
///
/// # Delay Schedule
///
/// Attempt 1 fails → wait 100ms + jitter
/// Attempt 2 fails → wait 200ms + jitter
/// Attempt 3 fails → wait 400ms + jitter (capped at 5s)
///
/// Jitter is a random 0-50ms to prevent thundering herd.
pub async fn with_backoff<F, Fut, T, E>(max_attempts: u32, operation: F) -> Result<T, E>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
    E: IsRetryable,
{
    let mut delay = INITIAL_DELAY;

    for attempt in 0..max_attempts {
        match operation().await {
            Ok(v) => return Ok(v),
            Err(e) if e.is_retryable() && attempt + 1 < max_attempts => {
                let jitter = Duration::from_millis(rand::random::<u64>() % 50);
                let wait = (delay + jitter).min(MAX_DELAY);
                tracing::warn!(
                    attempt = attempt + 1,
                    max_attempts,
                    wait_ms = wait.as_millis(),
                    "Retrying after retryable error"
                );
                tokio::time::sleep(wait).await;
                delay = (delay * 2).min(MAX_DELAY);
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!("loop must return before max_attempts is exceeded")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    impl IsRetryable for String {
        fn is_retryable(&self) -> bool {
            self == "retryable"
        }
    }

    #[tokio::test]
    async fn succeeds_on_first_attempt() {
        let result: Result<i32, String> = with_backoff(3, || async { Ok(42) }).await;
        assert_eq!(result.unwrap(), 42);
    }

    #[tokio::test]
    async fn retries_on_retryable_error() {
        let count = AtomicU32::new(0);
        let result: Result<i32, String> = with_backoff(3, || {
            let c = &count;
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n < 1 {
                    Err("retryable".to_string())
                } else {
                    Ok(42)
                }
            }
        })
        .await;
        assert_eq!(result.unwrap(), 42);
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn does_not_retry_non_retryable() {
        let count = AtomicU32::new(0);
        let result: Result<i32, String> = with_backoff(3, || {
            let c = &count;
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                Err("fatal".to_string())
            }
        })
        .await;
        assert!(result.is_err());
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn exhausts_retries() {
        let count = AtomicU32::new(0);
        let result: Result<i32, String> = with_backoff(2, || {
            let c = &count;
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                Err("retryable".to_string())
            }
        })
        .await;
        assert!(result.is_err());
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }
}
