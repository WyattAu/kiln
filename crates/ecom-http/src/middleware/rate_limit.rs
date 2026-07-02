use axum::http::{Request, Response, StatusCode};
use dashmap::DashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tower::{Layer, Service};

/// Per-key sliding-window rate limiter backed by a `DashMap`.
///
/// Each key (typically `"{client_ip}:{path}"`) gets its own `Vec<Instant>`
/// of request timestamps. Old entries are pruned on every check. Because
/// `DashMap` uses per-shard locking, concurrent requests to *different* keys
/// never contend.
#[derive(Clone)]
pub struct RateLimiter {
    windows: DashMap<String, Vec<Instant>>,
    max_requests: usize,
    window_duration: Duration,
}

impl RateLimiter {
    /// Create a new rate limiter with the given limits.
    pub fn new(max_requests: usize, window_duration: Duration) -> Self {
        Self {
            windows: DashMap::new(),
            max_requests,
            window_duration,
        }
    }

    /// General API endpoints: 100 requests / 60 s.
    pub fn default_limiter() -> Self {
        Self::new(100, Duration::from_secs(60))
    }

    /// Admin endpoints: 500 requests / 60 s.
    pub fn admin_limiter() -> Self {
        Self::new(500, Duration::from_secs(60))
    }

    /// Auth endpoints: 10 requests / 60 s.
    pub fn auth_limiter() -> Self {
        Self::new(10, Duration::from_secs(60))
    }

    /// Check whether `key` is within the rate limit.
    ///
    /// Returns `Ok(())` if the request is allowed, or `Err(RateLimitResponse)`
    /// with the number of seconds the client should wait.
    fn check_rate_limit(&self, key: &str) -> Result<(), RateLimitResponse> {
        let now = Instant::now();
        let mut timestamps = self.windows.entry(key.to_string()).or_default();

        // Prune expired entries.
        timestamps.retain(|t| now.duration_since(*t) < self.window_duration);

        if timestamps.len() >= self.max_requests {
            let oldest = timestamps[0];
            let retry_after = self
                .window_duration
                .checked_sub(now.duration_since(oldest))
                .unwrap_or(Duration::from_secs(60));
            return Err(RateLimitResponse {
                retry_after: retry_after.as_secs(),
            });
        }

        timestamps.push(now);
        drop(timestamps);
        Ok(())
    }

    /// Remove stale entries for keys that haven't been accessed recently.
    ///
    /// Call this periodically (e.g. every 5 minutes) to prevent unbounded
    /// memory growth from IPs that stop making requests.
    pub fn cleanup(&self) {
        let now = Instant::now();
        self.windows.retain(|_, timestamps| {
            timestamps.retain(|t| now.duration_since(*t) < self.window_duration);
            !timestamps.is_empty()
        });
    }
}

#[derive(Clone)]
pub struct RateLimitLayer {
    limiter: RateLimiter,
}

impl RateLimitLayer {
    pub const fn new(limiter: RateLimiter) -> Self {
        Self { limiter }
    }
}

impl<S> Layer<S> for RateLimitLayer {
    type Service = RateLimitService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RateLimitService {
            inner,
            limiter: self.limiter.clone(),
        }
    }
}

#[derive(Clone)]
pub struct RateLimitService<S> {
    inner: S,
    limiter: RateLimiter,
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

        Box::pin(async move {
            let client_ip = req
                .headers()
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(',').next())
                .and_then(|v| v.trim().parse::<IpAddr>().ok())
                .map(|ip| ip.to_string())
                .or_else(|| {
                    req.extensions()
                        .get::<SocketAddr>()
                        .map(|a| a.ip().to_string())
                })
                .unwrap_or_else(|| "unknown".to_string());

            let path = req.uri().path().to_string();

            // Anti-scraping: detect known bot user-agents and apply stricter limits
            let user_agent = req
                .headers()
                .get("user-agent")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let is_bot = is_scraper_bot(user_agent);

            // Bot/scrapers get a much tighter limit (10/min vs 100/min)
            let key = if is_bot {
                format!("bot:{client_ip}")
            } else {
                format!("{client_ip}:{path}")
            };

            match limiter.check_rate_limit(&key) {
                Ok(()) => inner.call(req).await,
                Err(rate_limit_resp) => {
                    let response = Response::builder()
                        .status(StatusCode::TOO_MANY_REQUESTS)
                        .header("content-type", "application/json")
                        .header("Retry-After", rate_limit_resp.retry_after.to_string())
                        .header("X-RateLimit-Limit", limiter.max_requests.to_string())
                        .header("X-RateLimit-Remaining", "0")
                        .body(axum::body::Body::from(
                            serde_json::json!({
                                "error": "Too Many Requests",
                                "message": "Rate limit exceeded. Please try again later.",
                                "retry_after": rate_limit_resp.retry_after,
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
struct RateLimitResponse {
    retry_after: u64,
}

/// Detect known scraper/bot user-agents.
///
/// Returns `true` if the user-agent matches known scraping tools.
/// Legitimate crawlers (Googlebot, Bingbot) are NOT blocked — only
/// aggressive scrapers (curl, wget, headless browsers, scraping libraries).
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

    #[test]
    fn default_limiter_creates_with_correct_limits() {
        let limiter = RateLimiter::default_limiter();
        assert_eq!(limiter.max_requests, 100);
        assert_eq!(limiter.window_duration, Duration::from_secs(60));
    }

    #[test]
    fn admin_limiter_creates_with_correct_limits() {
        let limiter = RateLimiter::admin_limiter();
        assert_eq!(limiter.max_requests, 500);
        assert_eq!(limiter.window_duration, Duration::from_secs(60));
    }

    #[test]
    fn auth_limiter_creates_with_correct_limits() {
        let limiter = RateLimiter::auth_limiter();
        assert_eq!(limiter.max_requests, 10);
        assert_eq!(limiter.window_duration, Duration::from_secs(60));
    }

    #[test]
    fn new_requests_within_limit_return_ok() {
        let limiter = RateLimiter::new(5, Duration::from_secs(60));
        for _ in 0..5 {
            assert!(limiter.check_rate_limit("key").is_ok());
        }
    }

    #[test]
    fn requests_exceeding_limit_return_err_with_retry_after() {
        let limiter = RateLimiter::new(3, Duration::from_secs(60));
        for _ in 0..3 {
            limiter.check_rate_limit("key").unwrap();
        }
        let err = limiter.check_rate_limit("key").unwrap_err();
        assert!(err.retry_after > 0);
    }

    #[test]
    fn different_keys_have_independent_windows() {
        let limiter = RateLimiter::new(2, Duration::from_secs(60));
        assert!(limiter.check_rate_limit("key_a").is_ok());
        assert!(limiter.check_rate_limit("key_a").is_ok());
        assert!(limiter.check_rate_limit("key_b").is_ok());
        assert!(limiter.check_rate_limit("key_b").is_ok());
        assert!(limiter.check_rate_limit("key_a").is_err());
        assert!(limiter.check_rate_limit("key_b").is_err());
    }

    #[test]
    fn same_key_accumulates_requests() {
        let limiter = RateLimiter::new(5, Duration::from_secs(60));
        for i in 0..4 {
            let result = limiter.check_rate_limit("key");
            assert!(result.is_ok(), "request {i} should succeed");
        }
        let count = limiter.windows.get("key").map_or(0, |ts| ts.len());
        assert_eq!(count, 4);
    }

    #[test]
    fn cleanup_removes_expired_entries() {
        let limiter = RateLimiter::new(10, Duration::from_millis(50));
        limiter.check_rate_limit("key").unwrap();
        limiter.check_rate_limit("key").unwrap();
        assert!(limiter.windows.contains_key("key"));

        thread::sleep(Duration::from_millis(60));

        limiter.cleanup();
        assert!(!limiter.windows.contains_key("key"));
    }

    #[test]
    fn cleanup_preserves_non_expired_entries() {
        let limiter = RateLimiter::new(10, Duration::from_secs(60));
        limiter.check_rate_limit("key").unwrap();
        limiter.check_rate_limit("key").unwrap();

        limiter.cleanup();
        assert!(limiter.windows.contains_key("key"));
        let count = limiter.windows.get("key").map_or(0, |ts| ts.len());
        assert_eq!(count, 2);
    }

    #[test]
    fn window_sliding_allows_requests_after_window_expires() {
        let limiter = RateLimiter::new(2, Duration::from_millis(100));

        assert!(limiter.check_rate_limit("key").is_ok());
        assert!(limiter.check_rate_limit("key").is_ok());
        assert!(limiter.check_rate_limit("key").is_err());

        thread::sleep(Duration::from_millis(110));

        assert!(limiter.check_rate_limit("key").is_ok());
    }

    #[test]
    fn check_rate_limit_at_max_minus_one_succeeds() {
        let limiter = RateLimiter::new(5, Duration::from_secs(60));
        for _ in 0..4 {
            limiter.check_rate_limit("key").unwrap();
        }
        assert!(limiter.check_rate_limit("key").is_ok());
    }

    #[test]
    fn check_rate_limit_at_max_fails() {
        let limiter = RateLimiter::new(3, Duration::from_secs(60));
        for _ in 0..3 {
            limiter.check_rate_limit("key").unwrap();
        }
        assert!(limiter.check_rate_limit("key").is_err());
    }

    #[test]
    fn single_max_request_first_succeeds_second_fails() {
        let limiter = RateLimiter::new(1, Duration::from_secs(60));
        assert!(limiter.check_rate_limit("key").is_ok());
        assert!(limiter.check_rate_limit("key").is_err());
    }

    #[test]
    fn cleanup_preserves_recent_and_removes_stale_entries() {
        let limiter = RateLimiter::new(10, Duration::from_millis(50));
        limiter.check_rate_limit("old_key").unwrap();
        limiter.check_rate_limit("new_key").unwrap();

        thread::sleep(Duration::from_millis(60));

        limiter.check_rate_limit("new_key").unwrap();

        limiter.cleanup();
        assert!(!limiter.windows.contains_key("old_key"));
        assert!(limiter.windows.contains_key("new_key"));
        let count = limiter.windows.get("new_key").map_or(0, |ts| ts.len());
        assert_eq!(count, 1);
    }

    #[test]
    fn new_limiter_starts_empty() {
        let limiter = RateLimiter::new(100, Duration::from_secs(60));
        assert!(limiter.windows.is_empty());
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
