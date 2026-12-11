//! Circuit breaker for external payment provider calls.
//!
//! Thin adapter over the estate's [`breaker`] crate (exact-pinned
//! `=2.0.2`): the crate owns the state machine, the half-open permit
//! accounting, and the model-checked transition logic; this module keeps
//! the engine's historical consecutive-failure surface (`allow()` gate +
//! manual `record_*`) so routes and `AppState` are untouched.
//!
//! Mapping (why behavior is unchanged):
//! - consecutive-streak tripping only: `failure_rate_threshold(0.0)`
//!   disables the crate's sliding-window rate path (`should_trip`
//!   short-circuits on `threshold > 0.0`).
//! - `allow()` is `!is_open()`: the crate's `current()` lazily upgrades
//!   `Open` to `HalfOpen` once the fixed wait elapses, reproducing the
//!   trial-request flow the routes implement.
//! - `success_threshold(1)` closes the circuit on the first successful
//!   half-open probe; any failed probe re-trips immediately: as before.
//! - the trip warn-log is re-emitted from the builder callback.
//!
//! Known divergence (unreachable here): `record_success()` while `Open`
//! closed the circuit in the old implementation and is a no-op in the
//! crate. No call site records success without a passing `allow()`.
//!
//! Pattern: Netflix Hystrix. States: Closed -> Open -> Half-Open -> Closed.

use std::sync::Arc;
use std::time::Duration;

/// Circuit breaker for a single external service.
///
/// Thread-safety and half-open permits are owned by the crate (lock-free
/// admission; state transitions under a `parking_lot` `RwLock`). Cheaply
/// cloneable (Arc-backed).
#[derive(Clone)]
pub struct CircuitBreaker {
    inner: Arc<breaker::CircuitBreaker>,
}

impl CircuitBreaker {
    /// Create a new circuit breaker.
    ///
    /// # Arguments
    /// * `failure_threshold` — Number of consecutive failures before opening
    /// * `reset_timeout` — How long to wait before allowing a trial request
    #[must_use]
    pub fn new(failure_threshold: u32, reset_timeout: Duration) -> Self {
        let config = breaker::CircuitBreakerConfig::builder()
            .consecutive_failures(failure_threshold)
            // 0.0 disables window-rate tripping: the engine contract is the
            // consecutive streak alone.
            .failure_rate_threshold(0.0)
            .backoff(breaker::BackoffStrategy::Fixed(reset_timeout))
            .success_threshold(1)
            .build();
        let threshold = failure_threshold;
        let inner = breaker::CircuitBreaker::builder(config)
            .on_state_change(move |prev, next| {
                if !matches!(prev, breaker::State::Open) && matches!(next, breaker::State::Open) {
                    tracing::warn!(
                        failures = threshold,
                        threshold,
                        "Circuit breaker opened — external service unhealthy"
                    );
                }
            })
            .build();
        Self {
            inner: Arc::new(inner),
        }
    }

    /// Returns true if the request should be allowed through.
    ///
    /// When the circuit is OPEN, returns false until the reset timeout
    /// has elapsed, after which the circuit reads as `HalfOpen` and the
    /// trial request is allowed.
    pub fn allow(&self) -> bool {
        !self.inner.is_open()
    }

    /// Record a successful request. Resets the failure counter and
    /// closes the circuit.
    pub fn record_success(&self) {
        self.inner.record_success();
    }

    /// Record a failed request. If the failure count reaches the
    /// threshold, the circuit opens.
    pub fn record_failure(&self) {
        self.inner.record_failure();
    }

    /// Current state as a string for logging/metrics.
    #[must_use]
    pub fn state_str(&self) -> &'static str {
        match self.inner.state() {
            breaker::State::Closed => "closed",
            breaker::State::Open => "open",
            breaker::State::HalfOpen => "half_open",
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
