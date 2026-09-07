//! Idempotency-Key intake for mutating endpoints.
//!
//! Double-tapped phones, retried proxies, and flaky mobile networks
//! must never create two orders or two payments. Endpoints that
//! create money-relevant resources accept an `Idempotency-Key`
//! header: the first request executes and its response is cached;
//! replays with the same key AND the same request fingerprint return
//! the cached response (`Idempotency-Replayed: true`) instead of
//! re-executing.
//!
//! Semantics (Stripe-style):
//! - same key + same fingerprint + completed → cached response replay;
//! - same key + same fingerprint + in flight  → `409` + `Retry-After: 1`;
//! - same key + different fingerprint          → `409` (key reuse is a
//!   client bug — surface it loudly);
//! - no key                                    → request passes through
//!   (adoption is encouraged via logs, not forced — a forced rollout
//!   would break every existing first-party client);
//! - execution failed with `5xx`               → reservation released,
//!   the client may retry the same key.
//!
//! The store is process-global (same pattern as the metrics registry):
//! single-replica deployments get exact replay semantics out of the box.
//! Brand binaries that run multiple replicas call
//! [`set_redis_pool`] once at startup (feature `redis-idempotency`) to
//! upgrade reservations to an atomic Redis Lua protocol; on Redis errors
//! the store degrades to the in-memory backend rather than failing open.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use dashmap::DashMap;
use ecom_core::CoreError;
use sha2::{Digest, Sha256};

/// Header clients use to opt a request into idempotent replay.
pub const IDEMPOTENCY_KEY_HEADER: HeaderName = HeaderName::from_static("idempotency-key");
/// Set on responses served from the replay cache.
pub const IDEMPOTENCY_REPLAYED_HEADER: HeaderName = HeaderName::from_static("idempotency-replayed");

/// How long a completed key's response stays replayable.
const TTL: Duration = Duration::from_hours(24);
/// Largest request body fingerprinted (matches the app's 5MB body limit
/// with headroom; JSON intake is orders of magnitude smaller).
const MAX_REQUEST_BODY: usize = 5 * 1024 * 1024;
/// Largest response body cached for replay.
const MAX_CACHED_RESPONSE: usize = 64 * 1024;
/// Longest accepted key (defensive — keys are client-chosen strings).
const MAX_KEY_LEN: usize = 128;

/// Mutating endpoints that accept idempotent replay. Exact-path matches:
/// sub-resources with path parameters (`/orders/{id}/review`,
/// `/admin/products/{id}/variants`, courier stop actions) are excluded —
/// extending the matcher to parameterized paths is future work.
///
/// Enrollment is safe by construction: requests WITHOUT an
/// `Idempotency-Key` pass straight through, so adding a path only
/// affects clients that explicitly opt in.
const IDEMPOTENT_PATHS: &[&str] = &[
    // Customer money paths.
    "/api/v1/orders",
    "/api/v1/payments",
    "/api/v1/orders/po",
    "/api/v1/subscriptions",
    "/api/v1/fena/payment/create",
    "/api/v1/revolut/payment/create",
    "/api/v1/gocardless/create",
    // Customer account + one-shot actions.
    "/api/v1/auth/register",
    "/api/v1/auth/register/rider",
    "/api/v1/account/creator/apply",
    "/api/v1/account/erasure",
    "/api/v1/gdpr/erasure",
    "/api/v1/push/subscribe",
    "/api/v1/contact",
    "/api/v1/consent/receipt",
    // Courier + ops creation.
    "/api/v1/courier/runs",
    // Admin creation (double-click protection for terminal operators).
    "/api/v1/admin/products",
    "/api/v1/admin/vendors",
    "/api/v1/admin/refunds",
    "/api/v1/admin/store-credit/grant",
    "/api/v1/admin/shipping/create",
    "/api/v1/admin/claims",
    "/api/v1/admin/views",
    "/api/v1/admin/blog",
    "/api/v1/admin/promo-codes",
    "/api/v1/admin/groups",
    "/api/v1/admin/api-keys",
    "/api/v1/admin/batches",
    "/api/v1/admin/dispatch/riders",
    "/api/v1/admin/dispatch/zones",
    "/api/v1/admin/locker-sites",
];

/// In-flight reservation TTL in Redis. A crashed holder blocks retries of
/// the same key for at most this long; completions overwrite with the
/// full 24 h replay TTL.
#[cfg(feature = "redis-idempotency")]
const INFLIGHT_TTL_SECS: u64 = 60;
/// Redis key namespace for reservations.
#[cfg(feature = "redis-idempotency")]
const REDIS_PREFIX: &str = "idem:";

/// Process-global store — every deployment gets replay protection with
/// zero wiring, mirroring the metrics registry pattern.
static STORE: std::sync::OnceLock<IdempotencyStore> = std::sync::OnceLock::new();

fn store() -> &'static IdempotencyStore {
    STORE.get_or_init(|| {
        let s = IdempotencyStore::new();
        if !cfg!(test) {
            tokio::spawn(async {
                let mut interval = tokio::time::interval(Duration::from_hours(1));
                loop {
                    interval.tick().await;
                    if let Some(store) = STORE.get() {
                        store.sweep();
                    }
                }
            });
        }
        s
    })
}

/// Upgrade the process-global store to Redis-backed reservations.
///
/// Brand binaries call this once at startup (after building their
/// `deadpool-redis` pool) when the `redis-idempotency` feature is enabled.
/// If requests already initialized the memory store, the upgrade is refused
/// with a warning — call before serving traffic.
#[cfg(feature = "redis-idempotency")]
pub fn set_redis_pool(pool: deadpool_redis::Pool) {
    if STORE.get().is_some() {
        tracing::warn!(
            "idempotency store already initialized — Redis upgrade refused; call set_redis_pool before serving traffic"
        );
    } else {
        let _ = STORE.set(IdempotencyStore::with_redis(pool));
        tracing::info!("idempotency store: using Redis backend");
    }
}

#[derive(Clone, Debug)]
struct Entry {
    fingerprint: String,
    completed: bool,
    cached: Option<CachedResponse>,
    expires_at: Instant,
}

#[derive(Clone, Debug)]
struct CachedResponse {
    status: StatusCode,
    content_type: Option<HeaderValue>,
    body: bytes::Bytes,
}

/// Atomic reservation outcome for a key.
#[derive(Debug)]
enum Reservation {
    /// Acquired — the caller may execute; drop without completion to
    /// release the key for retry.
    Acquired(ReservationGuard),
    /// Another request with this key is currently executing.
    InFlight,
    /// The key was already used for a different request payload.
    FingerprintMismatch,
    /// The key completed earlier — replay this response.
    Replay(CachedResponse),
}

/// Marks the key in-flight until dropped; completed explicitly via
/// [`IdempotencyStore::complete`]. On drop without completion the
/// reservation is released so the client can retry the same key.
#[derive(Debug)]
struct ReservationGuard {
    key: Arc<str>,
    fingerprint: Arc<str>,
    store: &'static IdempotencyStore,
}

impl Drop for ReservationGuard {
    fn drop(&mut self) {
        self.store.release(&self.key, &self.fingerprint);
    }
}

/// Idempotency store with pluggable backend.
///
/// The in-memory `DashMap` backend is exact for single-replica
/// deployments. The Redis backend (feature `redis-idempotency`) runs the
/// same protocol through atomic Lua scripts so N replicas share one
/// reservation namespace; on Redis errors it degrades to its embedded
/// memory map rather than failing open.
#[derive(Debug)]
pub struct IdempotencyStore {
    backend: StoreBackend,
}

#[derive(Debug)]
enum StoreBackend {
    Memory {
        entries: DashMap<String, Entry>,
    },
    #[cfg(feature = "redis-idempotency")]
    Redis {
        pool: deadpool_redis::Pool,
        fallback: DashMap<String, Entry>,
    },
}

impl IdempotencyStore {
    #[must_use]
    fn new() -> Self {
        Self {
            backend: StoreBackend::Memory {
                entries: DashMap::new(),
            },
        }
    }

    #[cfg(feature = "redis-idempotency")]
    #[must_use]
    fn with_redis(pool: deadpool_redis::Pool) -> Self {
        Self {
            backend: StoreBackend::Redis {
                pool,
                fallback: DashMap::new(),
            },
        }
    }

    /// Atomically reserve `key` for the request with `fingerprint`.
    #[allow(clippy::unused_async)]
    async fn reserve(&'static self, key: &str, fingerprint: String) -> Reservation {
        match &self.backend {
            StoreBackend::Memory { entries } => {
                Self::reserve_memory(entries, key, &fingerprint, self)
            }
            #[cfg(feature = "redis-idempotency")]
            StoreBackend::Redis { pool, fallback } => Self::reserve_redis(pool, key, &fingerprint)
                .await
                .map_or_else(
                    || {
                        tracing::warn!(
                            "idempotency Redis reserve failed — degrading to memory backend"
                        );
                        Self::reserve_memory(fallback, key, &fingerprint, self)
                    },
                    |r| self.wrap_redis(r, key, &fingerprint),
                ),
        }
    }

    /// Store the executed response against a reserved key.
    #[allow(clippy::unused_async)]
    #[cfg_attr(not(feature = "redis-idempotency"), allow(unused_variables))]
    async fn complete(&'static self, key: &str, fingerprint: &str, cached: Option<CachedResponse>) {
        match &self.backend {
            StoreBackend::Memory { entries } => {
                if let Some(mut e) = entries.get_mut(key) {
                    e.completed = true;
                    e.cached = cached;
                }
            }
            #[cfg(feature = "redis-idempotency")]
            StoreBackend::Redis { pool, fallback } => {
                if Self::complete_redis(pool, key, fingerprint, cached.clone()).await {
                    return;
                }
                tracing::warn!("idempotency Redis complete failed — recording in memory fallback");
                if let Some(mut e) = fallback.get_mut(key) {
                    e.completed = true;
                    e.cached = cached;
                }
            }
        }
    }

    /// Release an un-completed reservation (guard drop path).
    #[cfg_attr(not(feature = "redis-idempotency"), allow(unused_variables))]
    fn release(&'static self, key: &str, fingerprint: &str) {
        match &self.backend {
            StoreBackend::Memory { entries } => {
                entries.remove_if(key, |_, e| !e.completed && Instant::now() < e.expires_at);
            }
            #[cfg(feature = "redis-idempotency")]
            StoreBackend::Redis { pool, fallback } => {
                fallback.remove_if(key, |_, e| !e.completed && Instant::now() < e.expires_at);
                let pool = pool.clone();
                let key = key.to_string();
                let fp = fingerprint.to_string();
                tokio::spawn(async move {
                    Self::release_redis(&pool, &key, &fp).await;
                });
            }
        }
    }

    fn guard(&'static self, key: &str, fingerprint: &str) -> ReservationGuard {
        ReservationGuard {
            key: key.into(),
            fingerprint: fingerprint.into(),
            store: self,
        }
    }

    fn reserve_memory(
        entries: &DashMap<String, Entry>,
        key: &str,
        fingerprint: &str,
        store: &'static Self,
    ) -> Reservation {
        use dashmap::mapref::entry::Entry::{Occupied, Vacant};
        let now = Instant::now();

        match entries.entry(key.to_string()) {
            Vacant(v) => {
                v.insert(Entry {
                    fingerprint: fingerprint.to_string(),
                    completed: false,
                    cached: None,
                    expires_at: now + TTL,
                });
                Reservation::Acquired(store.guard(key, fingerprint))
            }
            Occupied(mut o) => {
                let e = o.get_mut();
                if now >= e.expires_at {
                    // Expired — replace atomically under the entry lock.
                    *e = Entry {
                        fingerprint: fingerprint.to_string(),
                        completed: false,
                        cached: None,
                        expires_at: now + TTL,
                    };
                    return Reservation::Acquired(store.guard(key, fingerprint));
                }
                if e.fingerprint != fingerprint {
                    return Reservation::FingerprintMismatch;
                }
                if e.completed {
                    if let Some(cached) = e.cached.clone() {
                        return Reservation::Replay(cached);
                    }
                    // Completed but not cacheable (e.g. body too large):
                    // replay as a generic success marker rather than
                    // re-executing side effects.
                    return Reservation::Replay(CachedResponse {
                        status: StatusCode::OK,
                        content_type: None,
                        body: bytes::Bytes::from_static(
                            b"{\"status\":\"success\",\"data\":{\"idempotent_replay\":true}}",
                        ),
                    });
                }
                Reservation::InFlight
            }
        }
    }

    /// Purge expired entries (memory backends only — Redis entries carry
    /// their own TTLs). Called opportunistically from the middleware and
    /// hourly from the background task; amortized O(n) on the sweep.
    fn sweep(&self) {
        let now = Instant::now();
        match &self.backend {
            StoreBackend::Memory { entries } => {
                entries.retain(|_, e| now < e.expires_at);
            }
            #[cfg(feature = "redis-idempotency")]
            StoreBackend::Redis { fallback, .. } => {
                fallback.retain(|_, e| now < e.expires_at);
            }
        }
    }
}

/// Redis backend glue (feature `redis-idempotency`).
#[cfg(feature = "redis-idempotency")]
impl IdempotencyStore {
    async fn reserve_redis(
        pool: &deadpool_redis::Pool,
        key: &str,
        fingerprint: &str,
    ) -> Option<redis_backend::RedisReserve> {
        redis_backend::reserve(pool, key, fingerprint).await
    }

    fn wrap_redis(
        &'static self,
        outcome: redis_backend::RedisReserve,
        key: &str,
        fingerprint: &str,
    ) -> Reservation {
        match outcome {
            redis_backend::RedisReserve::Acquired => {
                Reservation::Acquired(self.guard(key, fingerprint))
            }
            redis_backend::RedisReserve::InFlight => Reservation::InFlight,
            redis_backend::RedisReserve::FingerprintMismatch => Reservation::FingerprintMismatch,
            redis_backend::RedisReserve::Replay(cached) => Reservation::Replay(cached),
        }
    }

    async fn complete_redis(
        pool: &deadpool_redis::Pool,
        key: &str,
        fingerprint: &str,
        cached: Option<CachedResponse>,
    ) -> bool {
        redis_backend::complete(pool, key, fingerprint, cached).await
    }

    async fn release_redis(pool: &deadpool_redis::Pool, key: &str, fingerprint: &str) {
        redis_backend::release(pool, key, fingerprint).await;
    }
}

/// Hex alphabet for fingerprint rendering.
const HEX: &[u8; 16] = b"0123456789abcdef";

/// Redis Lua protocol for distributed reservations (feature
/// `redis-idempotency`).
///
/// One key per idempotency key (`idem:{key}`), one JSON document:
/// `{"fp","done","st","ct","body"}`. Reserve/complete/release are each a
/// single atomic script, so N replicas share one namespace with the same
/// Stripe-style semantics as the memory backend. In-flight markers carry
/// a 60 s TTL (a crashed holder blocks retries for at most a minute);
/// completions overwrite with the 24 h replay TTL.
#[cfg(feature = "redis-idempotency")]
mod redis_backend {
    use super::{CachedResponse, INFLIGHT_TTL_SECS, REDIS_PREFIX, TTL};
    use axum::http::{HeaderValue, StatusCode};
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as B64;

    /// Outcome of the Redis reserve script (guard attached by the caller).
    pub(super) enum RedisReserve {
        Acquired,
        InFlight,
        FingerprintMismatch,
        Replay(CachedResponse),
    }

    const RESERVE_SCRIPT: &str = r"
local e = redis.call('GET', KEYS[1])
if not e then
  redis.call('SET', KEYS[1], cjson.encode({fp=ARGV[1], done=0}), 'EX', ARGV[2])
  return 'ACQUIRED'
end
local d = cjson.decode(e)
if d.fp ~= ARGV[1] then return 'MISMATCH' end
if d.done == 1 then return 'REPLAY:' .. e end
return 'INFLIGHT'";

    const COMPLETE_SCRIPT: &str = r"
local e = redis.call('GET', KEYS[1])
if not e then return 0 end
local d = cjson.decode(e)
if d.fp ~= ARGV[1] or d.done == 1 then return 0 end
redis.call('SET', KEYS[1], ARGV[2], 'EX', ARGV[3])
return 1";

    const RELEASE_SCRIPT: &str = r"
local e = redis.call('GET', KEYS[1])
if not e then return 0 end
local d = cjson.decode(e)
if d.fp ~= ARGV[1] or d.done == 1 then return 0 end
return redis.call('DEL', KEYS[1])";

    fn redis_key(key: &str) -> String {
        format!("{REDIS_PREFIX}{key}")
    }

    const fn completed_ttl_secs() -> u64 {
        // `u64::max` is not const on the pinned toolchain — spell it out.
        if TTL.as_secs() == 0 { 1 } else { TTL.as_secs() }
    }

    /// Decode a stored completion document into a replay response.
    /// Documents without a status (uncacheable bodies) replay the generic
    /// success marker, mirroring the memory backend.
    fn decode_replay(doc: &str) -> Option<CachedResponse> {
        let v: serde_json::Value = serde_json::from_str(doc).ok()?;
        let body_b64 = v.get("body")?.as_str()?;
        let body = B64.decode(body_b64).ok()?;
        let status =
            StatusCode::from_u16(u16::try_from(v.get("st")?.as_u64()?).unwrap_or(200)).ok()?;
        let content_type = v
            .get("ct")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| HeaderValue::from_str(s).ok());
        Some(CachedResponse {
            status,
            content_type,
            body: bytes::Bytes::from(body),
        })
    }

    const fn generic_marker() -> CachedResponse {
        CachedResponse {
            status: StatusCode::OK,
            content_type: None,
            body: bytes::Bytes::from_static(
                b"{\"status\":\"success\",\"data\":{\"idempotent_replay\":true}}",
            ),
        }
    }

    pub(super) async fn reserve(
        pool: &deadpool_redis::Pool,
        key: &str,
        fingerprint: &str,
    ) -> Option<RedisReserve> {
        let mut conn = pool.get().await.ok()?;
        let outcome: String = redis::Script::new(RESERVE_SCRIPT)
            .key(redis_key(key))
            .arg(fingerprint)
            .arg(INFLIGHT_TTL_SECS)
            .invoke_async(&mut conn)
            .await
            .ok()?;
        match outcome.as_str() {
            "ACQUIRED" => Some(RedisReserve::Acquired),
            "INFLIGHT" => Some(RedisReserve::InFlight),
            "MISMATCH" => Some(RedisReserve::FingerprintMismatch),
            _ => {
                let doc = outcome.strip_prefix("REPLAY:")?;
                // A completion without a cached body replays the marker.
                let cached = decode_replay(doc).unwrap_or_else(generic_marker);
                Some(RedisReserve::Replay(cached))
            }
        }
    }

    pub(super) async fn complete(
        pool: &deadpool_redis::Pool,
        key: &str,
        fingerprint: &str,
        cached: Option<CachedResponse>,
    ) -> bool {
        let doc = match cached {
            Some(c) => {
                let status = c.status.as_u16();
                let content_type = c
                    .content_type
                    .as_ref()
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                serde_json::json!({
                    "fp": fingerprint,
                    "done": 1,
                    "st": status,
                    "ct": content_type,
                    "body": B64.encode(&c.body),
                })
                .to_string()
            }
            None => serde_json::json!({"fp": fingerprint, "done": 1}).to_string(),
        };
        let Ok(mut conn) = pool.get().await else {
            return false;
        };
        redis::Script::new(COMPLETE_SCRIPT)
            .key(redis_key(key))
            .arg(fingerprint)
            .arg(doc)
            .arg(completed_ttl_secs())
            .invoke_async::<i64>(&mut conn)
            .await
            .is_ok_and(|n| n == 1)
    }

    pub(super) async fn release(pool: &deadpool_redis::Pool, key: &str, fingerprint: &str) {
        let Ok(mut conn) = pool.get().await else {
            return;
        };
        let _: Result<i64, _> = redis::Script::new(RELEASE_SCRIPT)
            .key(redis_key(key))
            .arg(fingerprint)
            .invoke_async(&mut conn)
            .await;
    }
}

/// Fingerprint a request: method + path + body hash.
fn fingerprint(method: &axum::http::Method, path: &str, body: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(method.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(path.as_bytes());
    hasher.update(b"\0");
    hasher.update(body);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

/// Middleware entry point — see module docs for the semantics.
///
/// # Errors
///
/// Returns conflict responses for key misuse; all other errors are the
/// handler's own.
pub async fn idempotency_guard(req: Request, next: Next) -> Response {
    let is_idempotent_path =
        req.method() == axum::http::Method::POST && IDEMPOTENT_PATHS.contains(&req.uri().path());
    if !is_idempotent_path {
        return next.run(req).await;
    }

    let Some(key) = req
        .headers()
        .get(&IDEMPOTENCY_KEY_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|k| !k.is_empty())
    else {
        // Adoption is encouraged, not forced — existing first-party
        // clients must not break on rollout.
        tracing::debug!(
            path = %req.uri().path(),
            "mutating request without Idempotency-Key — recommend clients send one"
        );
        return next.run(req).await;
    };
    let key = key.to_string();
    if key.len() > MAX_KEY_LEN {
        return CoreError::BadRequest(format!(
            "Idempotency-Key must be at most {MAX_KEY_LEN} characters"
        ))
        .into_response();
    }

    // Buffer the request body for fingerprinting, then rebuild.
    let (parts, body) = req.into_parts();
    let body_bytes = match axum::body::to_bytes(body, MAX_REQUEST_BODY).await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(error = %e, "failed to buffer request for idempotency fingerprint");
            return CoreError::BadRequest("unreadable request body".into()).into_response();
        }
    };
    let fp = fingerprint(&parts.method, parts.uri.path(), &body_bytes);

    match store().reserve(&key, fp).await {
        Reservation::InFlight => {
            let mut resp = CoreError::Conflict(
                "a request with this Idempotency-Key is currently being processed".into(),
            )
            .into_response();
            resp.headers_mut()
                .insert("retry-after", HeaderValue::from_static("1"));
            resp
        }
        Reservation::FingerprintMismatch => CoreError::Conflict(
            "Idempotency-Key was already used for a different request payload".into(),
        )
        .into_response(),
        Reservation::Replay(cached) => {
            tracing::info!(path = %parts.uri.path(), "idempotent replay served from cache");
            let mut resp = Response::new(Body::from(cached.body));
            *resp.status_mut() = cached.status;
            if let Some(ct) = cached.content_type {
                resp.headers_mut()
                    .insert(axum::http::header::CONTENT_TYPE, ct);
            }
            resp.headers_mut().insert(
                IDEMPOTENCY_REPLAYED_HEADER,
                HeaderValue::from_static("true"),
            );
            resp
        }
        Reservation::Acquired(guard) => {
            // Rebuild the request with the buffered body.
            let req = Request::from_parts(parts, Body::from(body_bytes.clone()));
            let response = next.run(req).await;

            // Opportunistic expiry sweep (cheap, amortized).
            store().sweep();

            if response.status().is_server_error() {
                // 5xx: release the key so the client can retry it, but
                // pass the ORIGINAL error response through untouched.
                drop(guard);
                return response;
            }

            complete_and_rebuild(guard, response).await
        }
    }
}

/// Buffer an executed response, store it for replay, and rebuild the
/// response from the buffered body (the original was consumed by
/// buffering). Oversized bodies are marked complete without a cached
/// copy so replays get the generic marker instead of re-execution.
async fn complete_and_rebuild(guard: ReservationGuard, response: Response) -> Response {
    let (rparts, rbody) = response.into_parts();
    let status = rparts.status;
    let content_type = rparts
        .headers
        .get(axum::http::header::CONTENT_TYPE)
        .cloned();
    let Ok(bytes) = axum::body::to_bytes(rbody, MAX_CACHED_RESPONSE).await else {
        store().complete(&guard.key, &guard.fingerprint, None).await;
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = status;
        resp.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        return resp;
    };
    let cached = CachedResponse {
        status,
        content_type,
        body: bytes,
    };
    store()
        .complete(&guard.key, &guard.fingerprint, Some(cached.clone()))
        .await;
    let mut resp = Response::new(Body::from(cached.body));
    *resp.status_mut() = cached.status;
    if let Some(ct) = cached.content_type {
        resp.headers_mut()
            .insert(axum::http::header::CONTENT_TYPE, ct);
    }
    resp
}

#[cfg(all(test, feature = "redis-idempotency"))]
mod redis_backend_tests {
    use super::redis_backend;
    use super::{CachedResponse, IdempotencyStore, Reservation, StoreBackend};

    fn dead_pool() -> deadpool_redis::Pool {
        // Port 1 on loopback refuses instantly — every Redis op fails and
        // the store must degrade to its memory fallback instead of
        // failing open or closed.
        deadpool_redis::Config::from_url("redis://127.0.0.1:1")
            .create_pool(Some(deadpool_redis::Runtime::Tokio1))
            .unwrap()
    }

    const fn cached() -> CachedResponse {
        CachedResponse {
            status: axum::http::StatusCode::CREATED,
            content_type: None,
            body: bytes::Bytes::from_static(b"{\"created\":true}"),
        }
    }

    #[tokio::test]
    async fn redis_failure_degrades_to_memory_reserve_replay() {
        let store: &'static IdempotencyStore =
            Box::leak(Box::new(IdempotencyStore::with_redis(dead_pool())));
        assert!(matches!(store.backend, StoreBackend::Redis { .. }));

        let first = store.reserve("rk1", "fp1".to_string()).await;
        assert!(matches!(first, Reservation::Acquired(_)));
        drop(first);
        // Dropped guard released the in-memory fallback entry; a new
        // reservation with the same key succeeds instead of InFlight.
        let second = store.reserve("rk1", "fp1".to_string()).await;
        assert!(matches!(second, Reservation::Acquired(_)));
        drop(second);
    }

    #[tokio::test]
    async fn redis_failure_complete_records_in_fallback() {
        let store: &'static IdempotencyStore =
            Box::leak(Box::new(IdempotencyStore::with_redis(dead_pool())));
        let guard = store.reserve("rk2", "fp2".to_string()).await;
        assert!(matches!(guard, Reservation::Acquired(_)));
        let Reservation::Acquired(g) = guard else {
            unreachable!()
        };
        store.complete("rk2", "fp2", Some(cached())).await;
        drop(g);
        // Completed via fallback: same key+fingerprint replays.
        let replay = store.reserve("rk2", "fp2".to_string()).await;
        assert!(matches!(replay, Reservation::Replay(_)));
    }

    #[tokio::test]
    async fn reserve_release_roundtrip_against_dead_redis() {
        let pool = dead_pool();
        assert!(redis_backend::reserve(&pool, "rk3", "fp3").await.is_none());
        assert!(!redis_backend::complete(&pool, "rk3", "fp3", Some(cached())).await);
        // Release must not panic when Redis is down.
        redis_backend::release(&pool, "rk3", "fp3").await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::post;
    use http_body_util::BodyExt as _;
    use tower::ServiceExt;

    fn test_app() -> Router {
        Router::new()
            .route(
                "/api/v1/orders",
                post(|| async { axum::Json(serde_json::json!({"created": true})) }),
            )
            .layer(axum::middleware::from_fn(idempotency_guard))
    }

    fn request(key: Option<&str>, body: &'static str) -> Request {
        let mut builder = Request::builder()
            .method(axum::http::Method::POST)
            .uri("/api/v1/orders");
        if let Some(k) = key {
            builder = builder.header("idempotency-key", k);
        }
        builder.body(Body::from(body)).unwrap()
    }

    #[tokio::test]
    async fn replay_returns_cached_response() {
        let app = test_app();
        let first = app
            .clone()
            .oneshot(request(Some("k1"), "{\"a\":1}"))
            .await
            .unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        assert!(first.headers().get(&IDEMPOTENCY_REPLAYED_HEADER).is_none());

        let second = app.oneshot(request(Some("k1"), "{\"a\":1}")).await.unwrap();
        assert_eq!(second.status(), StatusCode::OK);
        assert_eq!(
            second.headers().get(&IDEMPOTENCY_REPLAYED_HEADER),
            Some(&HeaderValue::from_static("true"))
        );
        let body = second.into_body().collect().await.unwrap().to_bytes();
        assert!(
            body.windows(9).any(|w| w == b"\"created\""),
            "replayed body should contain the cached payload"
        );
    }

    #[tokio::test]
    async fn same_key_different_body_conflicts() {
        let app = test_app();
        let _ = app
            .clone()
            .oneshot(request(Some("k2"), "{\"a\":1}"))
            .await
            .unwrap();
        let second = app.oneshot(request(Some("k2"), "{\"a\":2}")).await.unwrap();
        assert_eq!(second.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn different_keys_both_execute() {
        let app = test_app();
        let a = app
            .clone()
            .oneshot(request(Some("ka"), "{\"a\":1}"))
            .await
            .unwrap();
        let b = app.oneshot(request(Some("kb"), "{\"a\":1}")).await.unwrap();
        assert_eq!(a.status(), StatusCode::OK);
        assert_eq!(b.status(), StatusCode::OK);
        assert!(b.headers().get(&IDEMPOTENCY_REPLAYED_HEADER).is_none());
    }

    #[tokio::test]
    async fn no_key_passes_through() {
        let app = test_app();
        let resp = app.oneshot(request(None, "{\"a\":1}")).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn non_gated_path_ignores_key() {
        let app = Router::new()
            .route("/api/v1/orders/validate", post(|| async { "ok" }))
            .layer(axum::middleware::from_fn(idempotency_guard));
        let req = Request::builder()
            .method(axum::http::Method::POST)
            .uri("/api/v1/orders/validate")
            .header("idempotency-key", "k3")
            .body(Body::from("{}"))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn key_length_is_bounded() {
        let app = test_app();
        let long_key = "x".repeat(MAX_KEY_LEN + 1);
        let resp = app
            .oneshot(request(Some(long_key.leak()), "{}"))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn fingerprint_is_stable_and_discriminating() {
        let method = axum::http::Method::POST;
        let same_body_1 = fingerprint(&method, "/api/v1/orders", b"{}");
        let same_body_2 = fingerprint(&method, "/api/v1/orders", b"{}");
        let diff_body = fingerprint(&method, "/api/v1/orders", b"{\"x\":1}");
        let diff_method = fingerprint(&axum::http::Method::PUT, "/api/v1/orders", b"{}");
        assert_eq!(same_body_1, same_body_2);
        assert_ne!(same_body_1, diff_body);
        assert_ne!(same_body_1, diff_method);
    }
}
