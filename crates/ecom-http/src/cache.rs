use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use serde::{Serialize, de::DeserializeOwned};

#[cfg(feature = "redis-cache")]
use fred::prelude::*;
#[cfg(feature = "redis-cache")]
use futures::StreamExt as _;

/// Multi-backend cache layer. Uses Redis when available, otherwise an in-memory
/// `DashMap` with per-entry TTL eviction.
#[derive(Clone)]
pub struct CacheLayer {
    inner: CacheInner,
    /// In-flight fill coalescing (see [`CacheLayer::dedup`]). Always
    /// process-local: cross-replica herds are bounded by the replica
    /// count, and the entry cache absorbs the rest.
    singleflight: Arc<DashMap<String, Arc<SingleflightSlot>>>,
}

/// One in-flight fill shared by concurrent waiters on the same key.
struct SingleflightSlot {
    notify: tokio::sync::Notify,
    result: tokio::sync::Mutex<SlotResult>,
}

/// Owner outcome, shared with waiters as serialized bytes.
#[derive(Clone, Default)]
enum SlotResult {
    /// Owner hasn't finished yet.
    #[default]
    Pending,
    /// Owner failed (or its success didn't serialize): waiters run the
    /// fill themselves.
    Failed,
    /// Owner succeeded — waiters deserialize and share.
    Ready(Vec<u8>),
}

impl SingleflightSlot {
    fn new() -> Self {
        Self {
            notify: tokio::sync::Notify::new(),
            result: tokio::sync::Mutex::new(SlotResult::Pending),
        }
    }
}

#[derive(Clone)]
enum CacheInner {
    #[cfg(feature = "redis-cache")]
    Redis(RedisClient),
    Memory {
        store: std::sync::Arc<DashMap<String, CacheEntry>>,
    },
}

/// Grace window where an expired entry is kept for `get_stale` DB-timeout
/// fallback. After this, the entry is evicted. Keeps the fallback useful
/// without monotonic growth (stale entries previously lived forever).
const STALE_GRACE: Duration = Duration::from_mins(1);

/// Hard cap to bound peak memory under `q`-spam (`products:search:{:?q}`)
/// combinatorial explosion. `2000 * 20KB ≈ 40 MB` — fits 512 MB free plan
/// with baseline. Evicted via single random entry before insert (O(1)).
const MAX_CACHE_ENTRIES: usize = 2000;

#[derive(Clone)]
struct CacheEntry {
    data: Vec<u8>,
    expires_at: Instant,
}

impl CacheLayer {
    /// Connect to Redis if a URL is provided (and the `redis-cache` feature is
    /// enabled). Falls back to in-memory on any error.
    #[allow(clippy::unused_async)]
    pub async fn new(redis_url: Option<&str>) -> Self {
        #[cfg(feature = "redis-cache")]
        if let Some(url) = redis_url {
            match Self::try_redis(url).await {
                Some(client) => {
                    return Self {
                        inner: CacheInner::Redis(client),
                        singleflight: Arc::new(DashMap::new()),
                    };
                }
                None => {
                    tracing::warn!("Redis unavailable, falling back to memory cache");
                }
            }
        }

        #[cfg(not(feature = "redis-cache"))]
        if redis_url.is_some() {
            tracing::warn!("Redis cache feature not enabled, using memory cache");
        }

        tracing::info!("Using in-memory cache");
        let store = std::sync::Arc::new(DashMap::new());
        if !cfg!(test) {
            let janitor_store = store.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_mins(1)).await;
                    let now = Instant::now();
                    janitor_store.retain(|_, v: &mut CacheEntry| now < v.expires_at + STALE_GRACE);
                }
            });
        }
        Self {
            inner: CacheInner::Memory { store },
            singleflight: Arc::new(DashMap::new()),
        }
    }

    #[cfg(feature = "redis-cache")]
    async fn try_redis(url: &str) -> Option<RedisClient> {
        let config = RedisConfig::from_url(url).ok()?;
        let client = RedisClient::new(config, None, None, None);
        client.init().await.ok()?;
        tracing::info!("Redis cache connected");
        Some(client)
    }

    /// Liveness probe for the cache backend: `PING` on Redis, always
    /// healthy for the in-memory store. Used by the readiness registry.
    #[allow(clippy::unused_async)]
    pub async fn ping(&self) -> bool {
        match &self.inner {
            #[cfg(feature = "redis-cache")]
            CacheInner::Redis(client) => client.ping::<String>().await.is_ok(),
            CacheInner::Memory { .. } => true,
        }
    }

    /// Backend name for diagnostics (`redis` or `memory`). Surfaces cache
    /// honesty: operators can see at a glance which backend is live.
    #[must_use]
    pub const fn backend_name(&self) -> &'static str {
        match &self.inner {
            #[cfg(feature = "redis-cache")]
            CacheInner::Redis(_) => "redis",
            CacheInner::Memory { .. } => "memory",
        }
    }

    /// Retrieve a cached value, ignoring TTL expiry.
    ///
    /// Returns stale data if the entry exists but has expired. This is
    /// the fallback path for DB timeouts: serve last-known-good data
    /// rather than returning a 500 to the customer.
    #[allow(clippy::unused_async)]
    pub async fn get_stale<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        match &self.inner {
            #[cfg(feature = "redis-cache")]
            CacheInner::Redis(_) => {
                // Redis doesn't keep expired entries — no stale fallback.
                None
            }
            CacheInner::Memory { store } => {
                let entry = store.get(key)?;
                if Instant::now() >= entry.expires_at + STALE_GRACE {
                    drop(entry);
                    store.remove(key);
                    return None;
                }
                serde_json::from_slice(&entry.data).ok()
            }
        }
    }

    /// Retrieve a cached value. Returns `None` on miss or deserialization error.
    #[allow(clippy::unused_async)] // async needed when redis-cache feature enabled
    pub async fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        match &self.inner {
            #[cfg(feature = "redis-cache")]
            CacheInner::Redis(client) => {
                let data: Option<String> = client.get(key).await.ok().flatten();
                data.and_then(|s| serde_json::from_str(&s).ok())
            }
            CacheInner::Memory { store } => {
                let entry = store.get(key)?;
                if Instant::now() >= entry.expires_at {
                    if Instant::now() >= entry.expires_at + STALE_GRACE {
                        drop(entry);
                        store.remove(key);
                    }
                    return None;
                }
                serde_json::from_slice(&entry.data).ok()
            }
        }
    }

    /// Insert a value into the cache with the given TTL.
    #[allow(clippy::unused_async)] // async needed when redis-cache feature enabled
    pub async fn set<T: Serialize + Sync>(&self, key: &str, value: &T, ttl: Duration) {
        match &self.inner {
            #[cfg(feature = "redis-cache")]
            CacheInner::Redis(client) => {
                if let Ok(json) = serde_json::to_string(value) {
                    let secs = i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX);
                    let _ = client
                        .set::<(), _, _>(
                            key,
                            json,
                            Some(fred::types::Expiration::EX(secs)),
                            None,
                            false,
                        )
                        .await;
                }
            }
            CacheInner::Memory { store } => {
                if let Ok(data) = serde_json::to_vec(value) {
                    let first_key = store.iter().next().map(|e| e.key().clone());
                    if store.len() >= MAX_CACHE_ENTRIES
                        && let Some(k) = first_key
                    {
                        store.remove(&k);
                    }
                    let entry = CacheEntry {
                        data,
                        expires_at: Instant::now() + ttl,
                    };
                    store.insert(key.to_string(), entry);
                }
            }
        }
    }

    /// Deduplicate an in-flight fill: concurrent callers with the same
    /// key share the owner's result instead of stampeding the database.
    ///
    /// Results cross the waiter boundary as serialized bytes (one slot
    /// type serves every cached shape); the serde round-trip is noise
    /// next to the database query it replaces.
    ///
    /// - Owner runs `fill`; success is shared with all waiters.
    /// - Waiters receive the shared success, or run `fill` themselves if
    ///   the owner failed or took longer than 10 s (degraded herd, never
    ///   a hang — owner panics/hangs can't wedge waiters forever).
    /// - The slot is removed before returning, so a later miss re-fills
    ///   (this is request coalescing, not caching — pair with `set`).
    pub async fn dedup<T, E, F>(&self, key: &str, fill: F) -> Result<T, E>
    where
        T: Serialize + DeserializeOwned + Send + 'static,
        E: Send + 'static,
        F: Future<Output = Result<T, E>> + Send + 'static,
    {
        let slot = Arc::new(SingleflightSlot::new());
        // The entry guard is held across the insert: exactly one caller
        // per key becomes the owner, the rest wait on its slot.
        match self.singleflight.entry(key.to_string()) {
            dashmap::mapref::entry::Entry::Occupied(o) => {
                let existing = o.get().clone();
                drop(o);
                return Self::await_slot(&existing, fill).await;
            }
            dashmap::mapref::entry::Entry::Vacant(v) => {
                v.insert(slot.clone());
            }
        }
        // Owner path (no map borrow held past the insert).
        let output = fill.await;
        let shared = output.as_ref().map_or(SlotResult::Failed, |v| {
            serde_json::to_vec(v).map_or(SlotResult::Failed, SlotResult::Ready)
        });
        *slot.result.lock().await = shared;
        slot.notify.notify_waiters();
        self.singleflight.remove(key);
        output
    }

    /// Wait for the owner's result, falling back to running `fill`
    /// directly after 10 s (owner failed, panicked, or hung) or when the
    /// shared bytes don't deserialize.
    async fn await_slot<T, E, F>(slot: &SingleflightSlot, fill: F) -> Result<T, E>
    where
        T: Serialize + DeserializeOwned + Send + 'static,
        E: Send + 'static,
        F: Future<Output = Result<T, E>> + Send + 'static,
    {
        let notified = tokio::time::timeout(Duration::from_secs(10), slot.notify.notified());
        if notified.await.is_ok() {
            let guard = slot.result.lock().await;
            if let SlotResult::Ready(bytes) = guard.clone()
                && let Ok(value) = serde_json::from_slice(bytes.as_slice())
            {
                return Ok(value);
            }
        }
        fill.await
    }

    /// Remove all entries whose key matches the glob pattern.
    /// Supports `*` as a trailing wildcard (e.g. `products:list:*`).
    #[allow(clippy::unused_async)] // async needed when redis-cache feature enabled
    pub async fn invalidate(&self, pattern: &str) {
        match &self.inner {
            #[cfg(feature = "redis-cache")]
            CacheInner::Redis(client) => {
                let mut scan = client.scan_buffered(pattern, None, None);
                let mut keys_to_delete: Vec<RedisKey> = Vec::new();
                while let Some(result) = scan.next().await {
                    if let Ok(key) = result {
                        keys_to_delete.push(key);
                    }
                }
                if !keys_to_delete.is_empty() {
                    let _ = client.del::<(), _>(keys_to_delete).await;
                }
            }
            CacheInner::Memory { store } => {
                store.retain(|k, _| !matches_pattern(k, pattern));
            }
        }
    }
}

/// Minimal glob matcher: trailing `*` = prefix match, leading `*` = suffix match,
/// otherwise exact equality.
fn matches_pattern(key: &str, pattern: &str) -> bool {
    pattern.strip_suffix('*').map_or_else(
        || {
            pattern
                .strip_prefix('*')
                .map_or_else(|| key == pattern, |suffix| key.ends_with(suffix))
        },
        |prefix| key.starts_with(prefix),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── matches_pattern ───────────────────────────────────────────────

    #[test]
    fn pattern_exact_match() {
        assert!(matches_pattern("products:list", "products:list"));
    }

    #[test]
    fn pattern_exact_mismatch() {
        assert!(!matches_pattern("products:list", "products:detail"));
    }

    #[test]
    fn pattern_trailing_star_prefix_match() {
        assert!(matches_pattern("products:list:all", "products:list:*"));
        assert!(matches_pattern("products:list:", "products:list:*"));
    }

    #[test]
    fn pattern_trailing_star_no_match() {
        assert!(!matches_pattern("orders:list", "products:*"));
    }

    #[test]
    fn pattern_leading_star_suffix_match() {
        assert!(matches_pattern("cache:products:list", "*:products:list"));
        assert!(matches_pattern("products:list", "*:list"));
    }

    #[test]
    fn pattern_leading_star_no_match() {
        assert!(!matches_pattern("products:list", "*:detail"));
    }

    #[test]
    fn pattern_empty_key_and_pattern() {
        assert!(matches_pattern("", ""));
    }

    #[test]
    fn pattern_empty_pattern_matches_empty_key() {
        assert!(matches_pattern("", ""));
    }

    #[test]
    fn pattern_star_matches_empty_string_suffix() {
        assert!(matches_pattern("abc", "abc*"));
    }

    #[test]
    fn pattern_star_only_matches_everything() {
        assert!(matches_pattern("anything", "*"));
    }

    // ── In-memory CacheLayer ──────────────────────────────────────────

    #[tokio::test]
    async fn memory_cache_set_and_get() {
        let cache = CacheLayer::new(None).await;
        cache
            .set("key1", &"value1".to_string(), Duration::from_mins(1))
            .await;

        let result: Option<String> = cache.get("key1").await;
        assert_eq!(result, Some("value1".to_string()));
    }

    #[tokio::test]
    async fn memory_cache_miss() {
        let cache = CacheLayer::new(None).await;
        let result: Option<String> = cache.get("nonexistent").await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn memory_cache_expired_entry() {
        let cache = CacheLayer::new(None).await;
        // TTL of 0 seconds means immediate expiry
        cache
            .set("key1", &"value1".to_string(), Duration::from_secs(0))
            .await;

        // Small sleep to ensure Instant::now() >= expires_at
        tokio::time::sleep(Duration::from_millis(10)).await;

        let result: Option<String> = cache.get("key1").await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn memory_cache_overwrite() {
        let cache = CacheLayer::new(None).await;
        cache
            .set("key1", &"first".to_string(), Duration::from_mins(1))
            .await;
        cache
            .set("key1", &"second".to_string(), Duration::from_mins(1))
            .await;

        let result: Option<String> = cache.get("key1").await;
        assert_eq!(result, Some("second".to_string()));
    }

    #[tokio::test]
    async fn memory_cache_invalidate_prefix() {
        let cache = CacheLayer::new(None).await;
        cache
            .set("products:1", &"a".to_string(), Duration::from_mins(1))
            .await;
        cache
            .set("products:2", &"b".to_string(), Duration::from_mins(1))
            .await;
        cache
            .set("orders:1", &"c".to_string(), Duration::from_mins(1))
            .await;

        cache.invalidate("products:*").await;

        assert!(cache.get::<String>("products:1").await.is_none());
        assert!(cache.get::<String>("products:2").await.is_none());
        assert_eq!(cache.get::<String>("orders:1").await, Some("c".to_string()));
    }

    #[tokio::test]
    async fn memory_cache_invalidate_exact() {
        let cache = CacheLayer::new(None).await;
        cache
            .set("key1", &"a".to_string(), Duration::from_mins(1))
            .await;
        cache
            .set("key2", &"b".to_string(), Duration::from_mins(1))
            .await;

        cache.invalidate("key1").await;

        assert!(cache.get::<String>("key1").await.is_none());
        assert_eq!(cache.get::<String>("key2").await, Some("b".to_string()));
    }

    #[tokio::test]
    async fn memory_cache_complex_type() {
        let cache = CacheLayer::new(None).await;
        let data = vec![1, 2, 3, 4, 5];
        cache.set("list", &data, Duration::from_mins(1)).await;

        let result: Option<Vec<i32>> = cache.get("list").await;
        assert_eq!(result, Some(data));
    }

    #[tokio::test]
    async fn memory_cache_stale_fallback_serves_expired() {
        let cache = CacheLayer::new(None).await;
        cache
            .set("key1", &"value1".to_string(), Duration::from_secs(0))
            .await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        // Normal get returns None (expired)
        let fresh: Option<String> = cache.get("key1").await;
        assert!(fresh.is_none());

        // Stale get returns the expired value
        let stale: Option<String> = cache.get_stale("key1").await;
        assert_eq!(stale, Some("value1".to_string()));
    }

    #[tokio::test]
    async fn memory_cache_stale_fallback_miss() {
        let cache = CacheLayer::new(None).await;
        let stale: Option<String> = cache.get_stale("never_set").await;
        assert!(stale.is_none());
    }
}

#[cfg(test)]
mod singleflight_tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn test_cache() -> CacheLayer {
        CacheLayer::new(None).await
    }

    #[tokio::test]
    async fn concurrent_waiters_share_one_fill() {
        let cache = test_cache().await;
        let fills = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..16 {
            let cache = cache.clone();
            let fills = fills.clone();
            handles.push(tokio::spawn(async move {
                cache
                    .dedup("hot-key", async move {
                        fills.fetch_add(1, Ordering::SeqCst);
                        // Hold the slot so waiters pile up behind the owner.
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        Ok::<_, String>("shared-value".to_string())
                    })
                    .await
            }));
        }
        let mut values = Vec::new();
        for h in handles {
            values.push(h.await.unwrap().unwrap());
        }
        assert!(
            values.iter().all(|v| v == "shared-value"),
            "every waiter must share the owner's result"
        );
        assert_eq!(
            fills.load(Ordering::SeqCst),
            1,
            "exactly one fill may execute for coalesced waiters"
        );
    }

    #[tokio::test]
    async fn owner_failure_falls_back_to_direct_fill() {
        let cache = test_cache().await;
        let fills = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let cache = cache.clone();
            let fills = fills.clone();
            handles.push(tokio::spawn(async move {
                cache
                    .dedup("flaky-key", async move {
                        let n = fills.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        // Whoever fills first fails; waiters must not hang
                        // or inherit the error — they run the fill
                        // themselves and succeed.
                        if n == 0 {
                            Err("boom".to_string())
                        } else {
                            Ok("recovered".to_string())
                        }
                    })
                    .await
            }));
        }
        let mut oks = 0;
        let mut errs = 0;
        for h in handles {
            match h.await.unwrap() {
                Ok(v) => {
                    assert_eq!(v, "recovered");
                    oks += 1;
                }
                // Only the owner itself may observe its own failure;
                // every waiter must have fallen back to a direct fill.
                Err(e) => {
                    assert_eq!(e, "boom");
                    errs += 1;
                }
            }
        }
        assert_eq!(errs, 1, "exactly the owner observes its own failure");
        assert_eq!(oks, 3, "all waiters recover via direct fill");
        assert!(fills.load(Ordering::SeqCst) >= 2);
    }

    #[tokio::test]
    async fn different_keys_do_not_coalesce() {
        let cache = test_cache().await;
        let fills = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for i in 0..8 {
            let cache = cache.clone();
            let fills = fills.clone();
            handles.push(tokio::spawn(async move {
                cache
                    .dedup(&format!("key-{i}"), async move {
                        fills.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        Ok::<_, String>(format!("v{i}"))
                    })
                    .await
            }));
        }
        for h in handles {
            h.await.unwrap().unwrap();
        }
        assert_eq!(fills.load(Ordering::SeqCst), 8);
    }
}
