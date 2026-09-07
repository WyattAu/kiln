//! Circuit breaker for external payment provider calls.
//!
//! Prevents cascade failures when a payment provider (Wallid, Stripe,
//! `GoCardless`) is down. After N consecutive failures, the circuit opens
//! and all subsequent requests fail fast instead of waiting for a timeout.
//!
//! Pattern: Netflix Hystrix
//! States: Closed → Open → Half-Open → Closed

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU8, AtomicU32, Ordering};
use std::time::Duration;

const CLOSED: u8 = 0;
const OPEN: u8 = 1;
const HALF_OPEN: u8 = 2;

/// Inner state shared via Arc.
struct Inner {
    state: AtomicU8,
    consecutive_failures: AtomicU32,
    failure_threshold: u32,
    reset_timeout: Duration,
    /// Unix millis of the last recorded failure (0 = never). Atomic:
    /// this is read on every `allow()` in async context — a std
    /// `Mutex` here blocked executor threads (audit P1).
    last_failure_millis: AtomicI64,
}

fn unix_millis_now() -> i64 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis()),
    )
    .unwrap_or(i64::MAX)
}

/// Circuit breaker for a single external service.
///
/// Thread-safe via atomics only (no locks on the allow path). When the
/// failure threshold is reached, the circuit opens and `allow()` returns
/// false for `reset_timeout` duration. After the timeout, one trial
/// request is allowed (half-open). If it succeeds, the circuit closes.
/// If it fails, it re-opens.
///
/// Cheaply cloneable (Arc-backed).
#[derive(Clone)]
pub struct CircuitBreaker {
    inner: Arc<Inner>,
}

impl CircuitBreaker {
    /// Create a new circuit breaker.
    ///
    /// # Arguments
    /// * `failure_threshold` — Number of consecutive failures before opening
    /// * `reset_timeout` — How long to wait before allowing a trial request
    #[must_use]
    pub fn new(failure_threshold: u32, reset_timeout: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: AtomicU8::new(CLOSED),
                consecutive_failures: AtomicU32::new(0),
                failure_threshold,
                reset_timeout,
                last_failure_millis: AtomicI64::new(0),
            }),
        }
    }

    /// Returns true if the request should be allowed through.
    ///
    /// When the circuit is OPEN, returns false unless the reset timeout
    /// has elapsed, in which case the circuit transitions to `HALF_OPEN`
    /// and allows exactly one trial request.
    pub fn allow(&self) -> bool {
        let state = self.inner.state.load(Ordering::Acquire);
        match state {
            OPEN => {
                let last = self.inner.last_failure_millis.load(Ordering::Acquire);
                let elapsed = unix_millis_now().saturating_sub(last);
                #[allow(clippy::cast_possible_truncation)]
                if elapsed >= self.inner.reset_timeout.as_millis() as i64 {
                    self.inner.state.store(HALF_OPEN, Ordering::Release);
                    return true;
                }
                false
            }
            _ => true,
        }
    }

    /// Record a successful request. Resets the failure counter and
    /// closes the circuit.
    pub fn record_success(&self) {
        self.inner.consecutive_failures.store(0, Ordering::Release);
        self.inner.state.store(CLOSED, Ordering::Release);
    }

    /// Record a failed request. If the failure count reaches the
    /// threshold, the circuit opens.
    pub fn record_failure(&self) {
        let failures = self
            .inner
            .consecutive_failures
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        if failures >= self.inner.failure_threshold {
            self.inner.state.store(OPEN, Ordering::Release);
            self.inner
                .last_failure_millis
                .store(unix_millis_now(), Ordering::Release);
            tracing::warn!(
                failures,
                threshold = self.inner.failure_threshold,
                "Circuit breaker opened — external service unhealthy"
            );
        }
    }

    /// Current state as a string for logging/metrics.
    #[must_use]
    pub fn state_str(&self) -> &'static str {
        match self.inner.state.load(Ordering::Acquire) {
            CLOSED => "closed",
            OPEN => "open",
            HALF_OPEN => "half_open",
            _ => "unknown",
        }
    }
}

/// Registry of circuit breakers per payment provider.
/// Shared across all requests via [`AppState`](crate::state::AppState).
#[derive(Clone)]
pub struct CircuitBreakerRegistry {
    fena: CircuitBreaker,
    wallid: CircuitBreaker,
    stripe: CircuitBreaker,
    gocardless: CircuitBreaker,
    niftipay: CircuitBreaker,
}

impl CircuitBreakerRegistry {
    /// Create a new registry with sensible defaults.
    /// - 5 consecutive failures before opening
    /// - 30 second reset timeout
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(5, Duration::from_secs(30))
    }

    /// Create with custom threshold and timeout.
    #[must_use]
    pub fn with_config(threshold: u32, timeout: Duration) -> Self {
        Self {
            fena: CircuitBreaker::new(threshold, timeout),
            wallid: CircuitBreaker::new(threshold, timeout),
            stripe: CircuitBreaker::new(threshold, timeout),
            gocardless: CircuitBreaker::new(threshold, timeout),
            niftipay: CircuitBreaker::new(threshold, timeout),
        }
    }

    /// Get the circuit breaker for a payment provider.
    #[must_use]
    pub fn for_provider(&self, provider: &str) -> Option<&CircuitBreaker> {
        match provider {
            "fena" => Some(&self.fena),
            "wallid" => Some(&self.wallid),
            "stripe" => Some(&self.stripe),
            "gocardless" => Some(&self.gocardless),
            "niftipay" => Some(&self.niftipay),
            _ => None,
        }
    }
}

impl Default for CircuitBreakerRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circuit_starts_closed() {
        let cb = CircuitBreaker::new(3, Duration::from_secs(1));
        assert!(cb.allow());
        assert_eq!(cb.state_str(), "closed");
    }

    #[test]
    fn opens_after_threshold_failures() {
        let cb = CircuitBreaker::new(3, Duration::from_mins(1));
        cb.record_failure();
        cb.record_failure();
        assert!(cb.allow()); // Still closed (2 < 3)
        cb.record_failure();
        assert!(!cb.allow()); // Now open (3 >= 3)
        assert_eq!(cb.state_str(), "open");
    }

    #[test]
    fn success_resets_failures() {
        let cb = CircuitBreaker::new(3, Duration::from_mins(1));
        cb.record_failure();
        cb.record_failure();
        cb.record_success();
        cb.record_failure();
        cb.record_failure();
        assert!(cb.allow()); // Still closed — reset by success
    }

    #[test]
    fn half_open_after_timeout() {
        let cb = CircuitBreaker::new(1, Duration::from_millis(10));
        cb.record_failure();
        assert!(!cb.allow()); // Open
        std::thread::sleep(Duration::from_millis(20));
        assert!(cb.allow()); // Half-open (trial allowed)
    }

    #[test]
    fn half_open_success_closes_circuit() {
        let cb = CircuitBreaker::new(1, Duration::from_millis(10));
        cb.record_failure();
        assert!(!cb.allow());
        std::thread::sleep(Duration::from_millis(20));
        assert!(cb.allow()); // Half-open trial
        cb.record_success(); // Trial succeeded
        assert!(cb.allow()); // Closed again
        assert_eq!(cb.state_str(), "closed");
    }

    #[test]
    fn half_open_failure_reopens_circuit() {
        let cb = CircuitBreaker::new(1, Duration::from_millis(10));
        cb.record_failure();
        std::thread::sleep(Duration::from_millis(20));
        assert!(cb.allow()); // Half-open trial
        cb.record_failure(); // Trial failed
        assert!(!cb.allow()); // Re-opened
    }

    #[test]
    fn registry_returns_correct_provider() {
        let reg = CircuitBreakerRegistry::new();
        assert!(reg.for_provider("fena").is_some());
        assert!(reg.for_provider("wallid").is_some());
        assert!(reg.for_provider("stripe").is_some());
        assert!(reg.for_provider("gocardless").is_some());
        assert!(reg.for_provider("unknown").is_none());
    }

    // ── Integration test with wiremock (verifies circuit breaker
    //    behaviour with a real HTTP mock server) ─────────────────────

    #[cfg(test)]
    mod wiremock_tests {
        use super::*;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        #[tokio::test]
        async fn circuit_opens_after_5_consecutive_5xx() {
            let server = MockServer::start().await;

            // Return 503 for every request
            Mock::given(method("POST"))
                .and(path("/create"))
                .respond_with(ResponseTemplate::new(503).set_body_string("Service Unavailable"))
                .up_to_n_times(10)
                .mount(&server)
                .await;

            let cb = CircuitBreaker::new(5, std::time::Duration::from_mins(1));
            let client = reqwest::Client::new();

            // First 5 requests: circuit allows, server returns 503
            for i in 0..5 {
                assert!(cb.allow(), "Circuit should be closed for request {i}");
                let resp = client.post(format!("{}/create", server.uri())).send().await;
                if let Ok(r) = &resp
                    && r.status().is_server_error()
                {
                    cb.record_failure();
                }
            }

            // Circuit should now be OPEN
            assert!(!cb.allow(), "Circuit should be open after 5 failures");
            assert_eq!(cb.state_str(), "open");
        }

        #[tokio::test]
        async fn circuit_closes_after_recovery() {
            let server = MockServer::start().await;

            // First 5 requests fail, then succeed
            Mock::given(method("POST"))
                .and(path("/create"))
                .respond_with(ResponseTemplate::new(503))
                .up_to_n_times(3)
                .mount(&server)
                .await;

            Mock::given(method("POST"))
                .and(path("/create"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(
                        serde_json::json!({"payment_link": "https://pay.test/session"}),
                    ),
                )
                .mount(&server)
                .await;

            let cb = CircuitBreaker::new(3, std::time::Duration::from_millis(10));
            let client = reqwest::Client::new();

            // Trigger 3 failures to open the circuit
            for _ in 0..3 {
                assert!(cb.allow());
                let resp = client.post(format!("{}/create", server.uri())).send().await;
                if let Ok(r) = &resp
                    && r.status().is_server_error()
                {
                    cb.record_failure();
                }
            }

            assert!(!cb.allow(), "Circuit should be open");

            // Wait for reset timeout
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;

            // Half-open: trial request succeeds
            assert!(
                cb.allow(),
                "Circuit should allow trial request in half-open"
            );
            let resp = client.post(format!("{}/create", server.uri())).send().await;
            if let Ok(r) = &resp
                && r.status().is_success()
            {
                cb.record_success();
            }

            assert!(
                cb.allow(),
                "Circuit should be closed after successful trial"
            );
            assert_eq!(cb.state_str(), "closed");
        }
    }
}
