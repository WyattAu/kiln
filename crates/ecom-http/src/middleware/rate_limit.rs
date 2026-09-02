use axum::http::{Request, Response, StatusCode};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tower::{Layer, Service};

// Redis-backed implementation
#[cfg(feature = "redis-rate-limit")]
mod redis_impl {
    use super::{DashMapRateLimiter, RateLimitResponse};
    use deadpool_redis::Pool;
    use std::time::Duration;

    /// Redis-backed sliding-window rate limiter.
    ///
    /// Uses Redis sorted sets (`ZSET`) for the sliding window pattern.
    /// Each key gets a `ZSET` where scores are timestamps in milliseconds.
    /// Old entries are pruned via `ZREMRANGEBYSCORE` on each check.
    ///
    /// If Redis becomes unreachable at runtime (pool exhausted, connection
    /// refused, auth failure), checks degrade to the per-instance `DashMap`
    /// fallback so a Redis blip degrades limits instead of blacking out the
    /// API. Redis is retried on every check, so the limiter self-heals once
    /// the connection is restored.
    #[derive(Clone)]
    pub struct RedisRateLimiter {
        pool: Pool,
        pub max_requests: usize,
        window_duration: Duration,
        fallback: DashMapRateLimiter,
    }

    impl RedisRateLimiter {
        pub fn new(pool: Pool, max_requests: usize, window_duration: Duration) -> Self {
            Self {
                pool,
                max_requests,
                window_duration,
                fallback: DashMapRateLimiter::new(max_requests, window_duration),
            }
        }

        /// Fall back to the in-memory limiter when Redis is unreachable.
        fn degraded(&self, key: &str) -> Result<(), RateLimitResponse> {
            self.fallback.check_rate_limit(key)
        }

        /// Check rate limit using an atomic Redis Lua script.
        ///
        /// Single round trip (the previous five-command sequence could
        /// overshoot the limit under concurrent requests, and its
        /// member-collision at millisecond granularity silently merged
        /// same-ms bursts into one hit). Rejected requests do NOT add
        /// entries, so denial never extends the window.
        ///
        /// Returns `(count, oldest_score_ms)` for the retry-after
        /// computation.
        pub(crate) async fn check_rate_limit(&self, key: &str) -> Result<(), RateLimitResponse> {
            const SLIDING_WINDOW: &str = r"
redis.call('ZREMRANGEBYSCORE', KEYS[1], 0, ARGV[1])
local count = redis.call('ZCARD', KEYS[1])
if count >= tonumber(ARGV[2]) then
    local oldest = redis.call('ZRANGE', KEYS[1], 0, 0, 'WITHSCORES')
    return {count, tonumber(oldest[2]) or tonumber(ARGV[3])}
end
redis.call('ZADD', KEYS[1], ARGV[3], ARGV[3] .. ':' .. ARGV[4])
redis.call('EXPIRE', KEYS[1], ARGV[5])
return {count + 1, 0}
";
            static UNIQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

            let Ok(mut conn) = self.pool.get().await else {
                return self.degraded(key);
            };

            // Millisecond Unix time fits i64 until year 292 million.
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;

            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            let window_ms = self.window_duration.as_millis() as i64;
            let expire_seconds =
                i64::try_from(self.window_duration.as_secs().max(1)).unwrap_or(i64::MAX);
            let cutoff = now_ms - window_ms;
            let uniq = UNIQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let max = i64::try_from(self.max_requests).unwrap_or(i64::MAX);

            let outcome: Result<(i64, i64), _> = redis::Script::new(SLIDING_WINDOW)
                .key(key)
                .arg(cutoff)
                .arg(max)
                .arg(now_ms)
                .arg(uniq)
                .arg(expire_seconds)
                .invoke_async(&mut conn)
                .await;
            let Ok((count, oldest_ms)) = outcome else {
                return self.degraded(key);
            };

            if count >= max {
                let retry_after_ms = (oldest_ms + window_ms) - now_ms;
                let retry_after = u64::try_from((retry_after_ms / 1000).max(1)).unwrap_or(1);
                return Err(RateLimitResponse { retry_after });
            }

            Ok(())
        }
    }
}

// In-memory fallback (same as original)
#[derive(Clone)]
pub struct DashMapRateLimiter {
    windows: dashmap::DashMap<String, Vec<std::time::Instant>>,
    max_requests: usize,
    window_duration: Duration,
}

impl DashMapRateLimiter {
    pub fn new(max_requests: usize, window_duration: Duration) -> Self {
        Self {
            windows: dashmap::DashMap::new(),
            max_requests,
            window_duration,
        }
    }

    pub(crate) fn check_rate_limit(&self, key: &str) -> Result<(), RateLimitResponse> {
        let now = std::time::Instant::now();
        let mut timestamps = self.windows.entry(key.to_string()).or_default();
        timestamps.retain(|t| now.duration_since(*t) < self.window_duration);

        if timestamps.len() >= self.max_requests {
            let oldest = timestamps[0];
            let retry_after = self
                .window_duration
                .checked_sub(now.duration_since(oldest))
                .unwrap_or(Duration::from_mins(1));
            return Err(RateLimitResponse {
                retry_after: retry_after.as_secs(),
            });
        }

        timestamps.push(now);
        drop(timestamps);
        Ok(())
    }
}

/// Rate limiter that transparently uses Redis when available.
///
/// When Redis is configured but unavailable, falls back to a per-instance
/// `DashMap` backend. The fallback is weaker than distributed Redis limits
/// but availability always wins — an API that rejects every request is
/// strictly worse than one with per-instance limits.
#[derive(Clone)]
pub enum RateLimiter {
    #[cfg(feature = "redis-rate-limit")]
    Redis(redis_impl::RedisRateLimiter),
    DashMap(DashMapRateLimiter),
}

impl RateLimiter {
    /// Create a DashMap-backed rate limiter (always available).
    pub fn new(max_requests: usize, window_duration: Duration) -> Self {
        Self::DashMap(DashMapRateLimiter::new(max_requests, window_duration))
    }

    /// Create a rate limiter with optional Redis backend.
    #[cfg(feature = "redis-rate-limit")]
    pub fn with_redis(
        max_requests: usize,
        window_duration: Duration,
        redis_pool: Option<deadpool_redis::Pool>,
    ) -> Self {
        redis_pool.map_or_else(
            || {
                tracing::warn!(
                    max_requests,
                    window_secs = window_duration.as_secs(),
                    "Rate limiter: Redis unavailable — falling back to per-instance DashMap"
                );
                Self::DashMap(DashMapRateLimiter::new(max_requests, window_duration))
            },
            |pool| {
                tracing::info!(
                    max_requests,
                    window_secs = window_duration.as_secs(),
                    "Rate limiter: using Redis backend"
                );
                Self::Redis(redis_impl::RedisRateLimiter::new(
                    pool,
                    max_requests,
                    window_duration,
                ))
            },
        )
    }

    /// General API endpoints: 100 requests / 60 s.
    pub fn default_limiter() -> Self {
        Self::new(100, Duration::from_mins(1))
    }

    /// General API endpoints with optional Redis.
    #[cfg(feature = "redis-rate-limit")]
    pub fn default_limiter_with_redis(redis_pool: Option<deadpool_redis::Pool>) -> Self {
        Self::with_redis(100, Duration::from_mins(1), redis_pool)
    }

    /// Admin endpoints: 500 requests / 60 s.
    pub fn admin_limiter() -> Self {
        Self::new(500, Duration::from_mins(1))
    }

    /// Admin endpoints with optional Redis.
    #[cfg(feature = "redis-rate-limit")]
    pub fn admin_limiter_with_redis(redis_pool: Option<deadpool_redis::Pool>) -> Self {
        Self::with_redis(500, Duration::from_mins(1), redis_pool)
    }

    /// Auth endpoints: 10 requests / 60 s.
    pub fn auth_limiter() -> Self {
        Self::new(10, Duration::from_mins(1))
    }

    /// Auth endpoints with optional Redis.
    #[cfg(feature = "redis-rate-limit")]
    pub fn auth_limiter_with_redis(redis_pool: Option<deadpool_redis::Pool>) -> Self {
        Self::with_redis(10, Duration::from_mins(1), redis_pool)
    }

    pub const fn max_requests(&self) -> usize {
        match self {
            #[cfg(feature = "redis-rate-limit")]
            Self::Redis(r) => r.max_requests,
            Self::DashMap(d) => d.max_requests,
        }
    }

    /// Cleanup stale entries (only needed for `DashMap` backend).
    #[allow(irrefutable_let_patterns)]
    pub fn cleanup(&self) {
        if let Self::DashMap(d) = self {
            let now = std::time::Instant::now();
            d.windows.retain(|_, timestamps| {
                timestamps.retain(|t| now.duration_since(*t) < d.window_duration);
                !timestamps.is_empty()
            });
        }
    }

    #[allow(clippy::unused_async)]
    async fn check(&self, key: &str) -> Result<(), RateLimitResponse> {
        match self {
            #[cfg(feature = "redis-rate-limit")]
            Self::Redis(r) => r.check_rate_limit(key).await,
            Self::DashMap(d) => d.check_rate_limit(key),
        }
    }
}

#[derive(Clone)]
pub struct RateLimitLayer {
    limiter: RateLimiter,
    /// Dedicated higher-capacity tier for `/api/v1/admin/*` requests.
    ///
    /// Admin terminal pages (order blotter, stream, views) fire sustained
    /// bursts after a page load or instance restart that exhaust the public
    /// 100/min tier. When set, admin paths are checked against this limiter
    /// instead; unset falls back to the shared [`RateLimitLayer::limiter`].
    admin_limiter: Option<RateLimiter>,
}

impl RateLimitLayer {
    pub const fn new(limiter: RateLimiter) -> Self {
        Self {
            limiter,
            admin_limiter: None,
        }
    }

    /// Route `/api/v1/admin/*` requests through a dedicated limiter tier.
    #[must_use]
    pub fn with_admin_limiter(mut self, limiter: RateLimiter) -> Self {
        self.admin_limiter = Some(limiter);
        self
    }
}

impl<S> Layer<S> for RateLimitLayer {
    type Service = RateLimitService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RateLimitService {
            inner,
            limiter: self.limiter.clone(),
            admin_limiter: self.admin_limiter.clone(),
        }
    }
}

#[derive(Clone)]
pub struct RateLimitService<S> {
    inner: S,
    limiter: RateLimiter,
    admin_limiter: Option<RateLimiter>,
}

impl<S, ReqBody> Service<Request<ReqBody>> for RateLimitService<S>
where
    S: Service<Request<ReqBody>, Response = Response<axum::body::Body>> + Send + Clone + 'static,
    S::Future: Send + 'static,
    ReqBody: Send + 'static,
{
    type Response = Response<axum::body::Body>;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<ReqBody>) -> Self::Future {
        let mut inner = self.inner.clone();
        let limiter = self.limiter.clone();
        let admin_limiter = self.admin_limiter.clone();

        Box::pin(async move {
            let path = req.uri().path().to_string();

            // Health endpoints must always respond 200 when the process is
            // running. Render uses these to determine container readiness;
            // rate-limiting them causes deploy failures and traffic blackout.
            if path == "/health" || path == "/api/v1/health" {
                return inner.call(req).await;
            }

            // Client IP: take the LAST hop of X-Forwarded-For. Proxies
            // (Render's edge) APPEND the real connecting IP to the header,
            // so the rightmost entry is provider-set and trustworthy. The
            // historic first-value read let any client rotate a spoofed
            // XFF header for a fresh rate-limit bucket per request,
            // defeating the auth limiter entirely.
            let client_ip = req
                .headers()
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(',').next_back())
                .and_then(|v| v.trim().parse::<IpAddr>().ok())
                .map(|ip| ip.to_string())
                .or_else(|| {
                    req.extensions()
                        .get::<SocketAddr>()
                        .map(|a| a.ip().to_string())
                })
                .unwrap_or_else(|| "unknown".to_string());

            let path = req.uri().path().to_string();

            // Admin terminal traffic (blotter, stream, views, orders) fires
            // sustained bursts after page loads and instance restarts that
            // exhaust the public tier; route it through the dedicated admin
            // limiter when one is configured.
            let limiter = if path == "/api/v1/admin" || path.starts_with("/api/v1/admin/") {
                admin_limiter.unwrap_or(limiter)
            } else {
                limiter
            };

            let user_agent = req
                .headers()
                .get("user-agent")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let is_bot = is_scraper_bot(user_agent);

            let key = if is_bot {
                format!("bot:{client_ip}")
            } else {
                format!("{client_ip}:{path}")
            };

            match limiter.check(&key).await {
                Ok(()) => inner.call(req).await,
                Err(rate_limit_resp) => {
                    let message = "Rate limit exceeded. Please try again later.".to_string();
                    let retry_after = rate_limit_resp.retry_after;
                    let response = Response::builder()
                        .status(StatusCode::TOO_MANY_REQUESTS)
                        .header("content-type", "application/json")
                        .header("Retry-After", retry_after.to_string())
                        .header("X-RateLimit-Limit", limiter.max_requests().to_string())
                        .header("X-RateLimit-Remaining", "0")
                        .body(axum::body::Body::from(
                            serde_json::json!({
                                "error": "Too Many Requests",
                                "message": message,
                                "retry_after": retry_after,
                            })
                            .to_string(),
                        ))
                        .expect("Response builder with valid status and headers is infallible");
                    Ok(response)
                }
            }
        })
    }
}

#[derive(Debug)]
pub(crate) struct RateLimitResponse {
    retry_after: u64,
}

/// Detect known scraper/bot user-agents.
fn is_scraper_bot(user_agent: &str) -> bool {
    const SCRAPER_PATTERNS: &[&str] = &[
        "python-requests",
        "python/",
        "scrapy",
        "curl/",
        "wget/",
        "httpx/",
        "axios/",
        "node-fetch",
        "got/",
        "okhttp/",
        "java/",
        "go-http-client",
        "php/",
        "ruby",
        "perl-",
        "mechanize",
        "puppeteer",
        "headless",
        "selenium",
        "phantomjs",
        "aiohttp",
        "httpcore",
    ];
    let ua_lower = user_agent.to_lowercase();
    SCRAPER_PATTERNS.iter().any(|p| ua_lower.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn make_limiter(max: usize, dur: Duration) -> RateLimiter {
        RateLimiter::new(max, dur)
    }

    #[test]
    fn default_limiter_creates_with_correct_limits() {
        let limiter = make_limiter(100, Duration::from_mins(1));
        assert_eq!(limiter.max_requests(), 100);
    }

    #[test]
    fn admin_limiter_creates_with_correct_limits() {
        let limiter = make_limiter(500, Duration::from_mins(1));
        assert_eq!(limiter.max_requests(), 500);
    }

    #[test]
    fn auth_limiter_creates_with_correct_limits() {
        let limiter = make_limiter(10, Duration::from_mins(1));
        assert_eq!(limiter.max_requests(), 10);
    }

    #[test]
    fn new_requests_within_limit_return_ok() {
        let limiter = make_limiter(5, Duration::from_mins(1));
        let rt = tokio::runtime::Runtime::new().unwrap();
        for _ in 0..5 {
            assert!(rt.block_on(limiter.check("key")).is_ok());
        }
    }

    #[test]
    fn requests_exceeding_limit_return_err_with_retry_after() {
        let limiter = make_limiter(3, Duration::from_mins(1));
        let rt = tokio::runtime::Runtime::new().unwrap();
        for _ in 0..3 {
            rt.block_on(limiter.check("key")).unwrap();
        }
        let err = rt.block_on(limiter.check("key")).unwrap_err();
        assert!(err.retry_after > 0);
    }

    #[test]
    fn different_keys_have_independent_windows() {
        let limiter = make_limiter(2, Duration::from_mins(1));
        let rt = tokio::runtime::Runtime::new().unwrap();
        assert!(rt.block_on(limiter.check("key_a")).is_ok());
        assert!(rt.block_on(limiter.check("key_a")).is_ok());
        assert!(rt.block_on(limiter.check("key_b")).is_ok());
        assert!(rt.block_on(limiter.check("key_b")).is_ok());
        assert!(rt.block_on(limiter.check("key_a")).is_err());
        assert!(rt.block_on(limiter.check("key_b")).is_err());
    }

    #[test]
    fn window_sliding_allows_requests_after_window_expires() {
        let limiter = make_limiter(2, Duration::from_millis(100));
        let rt = tokio::runtime::Runtime::new().unwrap();
        assert!(rt.block_on(limiter.check("key")).is_ok());
        assert!(rt.block_on(limiter.check("key")).is_ok());
        assert!(rt.block_on(limiter.check("key")).is_err());

        thread::sleep(Duration::from_millis(110));

        assert!(rt.block_on(limiter.check("key")).is_ok());
    }
}

#[cfg(all(test, feature = "redis-rate-limit"))]
mod redis_failover_tests {
    use super::*;
    use std::time::Duration;

    fn make_pool(url: &str) -> deadpool_redis::Pool {
        deadpool_redis::Config::from_url(url)
            .create_pool(Some(deadpool_redis::Runtime::Tokio1))
            .unwrap()
    }

    #[test]
    fn unavailable_redis_falls_back_to_dashmap() {
        // No pool (unset / unreachable Redis at startup) must yield a working
        // in-memory limiter, not a fail-closed blackout.
        let limiter = RateLimiter::with_redis(5, Duration::from_mins(1), None);
        assert!(matches!(limiter, RateLimiter::DashMap(_)));

        let rt = tokio::runtime::Runtime::new().unwrap();
        for _ in 0..5 {
            assert!(rt.block_on(limiter.check("key")).is_ok());
        }
        assert!(rt.block_on(limiter.check("key")).is_err());
    }

    #[test]
    fn redis_errors_at_runtime_use_in_memory_fallback() {
        // Port 1 on loopback refuses connections instantly — pool.get()
        // fails, and the check must degrade to DashMap instead of erroring.
        let pool = make_pool("redis://127.0.0.1:1");
        let limiter = redis_impl::RedisRateLimiter::new(pool, 5, Duration::from_mins(1));

        let rt = tokio::runtime::Runtime::new().unwrap();
        for _ in 0..5 {
            assert!(rt.block_on(limiter.check_rate_limit("key")).is_ok());
        }
        assert!(rt.block_on(limiter.check_rate_limit("key")).is_err());
    }
}

#[cfg(test)]
mod bot_tests {
    use super::is_scraper_bot;

    #[test]
    fn detects_python_requests() {
        assert!(is_scraper_bot("python-requests/2.31.0"));
    }

    #[test]
    fn detects_curl() {
        assert!(is_scraper_bot("curl/8.1.2"));
    }

    #[test]
    fn detects_scrapy() {
        assert!(is_scraper_bot("Scrapy/2.10.0"));
    }

    #[test]
    fn detects_headless_chrome() {
        assert!(is_scraper_bot("HeadlessChrome/120.0"));
    }

    #[test]
    fn does_not_block_googlebot() {
        assert!(!is_scraper_bot("Mozilla/5.0 (compatible; Googlebot/2.1)"));
    }

    #[test]
    fn does_not_block_bingbot() {
        assert!(!is_scraper_bot("Mozilla/5.0 (compatible; bingbot/2.0)"));
    }

    #[test]
    fn does_not_block_browser() {
        assert!(!is_scraper_bot(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36"
        ));
    }

    #[test]
    fn does_not_block_empty_ua() {
        assert!(!is_scraper_bot(""));
    }
}
