//! Retry with exponential backoff and jitter for external API calls.
//!
//! Usage:
//! ```ignore
//! use retry_backoff::RetryConfig;
//!
//! let result = retry::with_backoff(&RetryConfig::default(), || async {
//!     client.post(url).send().await
//! }).await;
//! ```

pub use retry_backoff::{IsRetryable, RetryConfig, RetryError, with_backoff};

/// Newtype wrapper for `reqwest::Error` to implement [`IsRetryable`].
///
/// This exists because of Rust's orphan rules — we can't implement
/// a foreign trait on a foreign type directly.
#[derive(Debug)]
pub struct ReqwestError(pub reqwest::Error);

impl std::fmt::Display for ReqwestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl IsRetryable for ReqwestError {
    fn is_retryable(&self) -> bool {
        self.0.is_timeout() || self.0.is_connect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    struct TestError(String);

    impl IsRetryable for TestError {
        fn is_retryable(&self) -> bool {
            self.0 == "retryable"
        }
    }

    impl From<String> for TestError {
        fn from(s: String) -> Self {
            Self(s)
        }
    }

    impl std::fmt::Display for TestError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}", self.0)
        }
    }

    impl std::error::Error for TestError {}

    #[tokio::test]
    async fn succeeds_on_first_attempt() {
        let config = RetryConfig::no_retries();
        let result: Result<i32, RetryError<TestError>> =
            with_backoff(&config, || async { Ok(42) }).await;
        assert_eq!(result.unwrap(), 42);
    }

    #[tokio::test]
    async fn retries_on_retryable_error() {
        let count = Arc::new(AtomicU32::new(0));
        let config = RetryConfig {
            initial_delay: std::time::Duration::from_millis(1),
            jitter: false,
            ..Default::default()
        };

        let result: Result<i32, RetryError<TestError>> = with_backoff(&config, || {
            let c = count.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n < 1 {
                    Err("retryable".to_string().into())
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
        let count = Arc::new(AtomicU32::new(0));
        let config = RetryConfig::aggressive();

        let result: Result<i32, RetryError<TestError>> = with_backoff(&config, || {
            let c = count.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                Err("fatal".to_string().into())
            }
        })
        .await;
        assert!(result.is_err());
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn exhausts_retries() {
        let count = Arc::new(AtomicU32::new(0));
        let config = RetryConfig {
            max_retries: 1,
            initial_delay: std::time::Duration::from_millis(1),
            jitter: false,
            ..Default::default()
        };

        let result: Result<i32, RetryError<TestError>> = with_backoff(&config, || {
            let c = count.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                Err("retryable".to_string().into())
            }
        })
        .await;
        assert!(result.is_err());
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }
}
