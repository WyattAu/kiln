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
//! single-replica deployments get exact replay semantics; multi-replica
//! deduplication is a Redis-backed store away (the trait is the seam).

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
/// sub-resources (`/orders/validate`, `/payments/{id}/...`) are excluded.
const IDEMPOTENT_PATHS: &[&str] = &["/api/v1/orders", "/api/v1/payments"];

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
/// [`IdempotencyStore::complete`].
#[derive(Debug)]
struct ReservationGuard {
    key: Arc<str>,
    store: &'static IdempotencyStore,
}

impl Drop for ReservationGuard {
    fn drop(&mut self) {
        // Remove only if still in-flight (a competing `complete` wins).
        self.store.entries.remove_if(self.key.as_ref(), |_, e| {
            !e.completed && Instant::now() < e.expires_at
        });
    }
}

/// Process-global idempotency store (`DashMap` backend).
#[derive(Debug)]
pub struct IdempotencyStore {
    entries: DashMap<String, Entry>,
}

impl IdempotencyStore {
    #[must_use]
    fn new() -> Self {
        Self {
            entries: DashMap::new(),
        }
    }

    /// Atomically reserve `key` for the request with `fingerprint`.
    fn reserve(&'static self, key: &str, fingerprint: String) -> Reservation {
        use dashmap::mapref::entry::Entry::{Occupied, Vacant};
        let now = Instant::now();

        match self.entries.entry(key.to_string()) {
            Vacant(v) => {
                v.insert(Entry {
                    fingerprint,
                    completed: false,
                    cached: None,
                    expires_at: now + TTL,
                });
                Reservation::Acquired(ReservationGuard {
                    key: key.into(),
                    store: self,
                })
            }
            Occupied(mut o) => {
                let e = o.get_mut();
                if now >= e.expires_at {
                    // Expired — replace atomically under the entry lock.
                    *e = Entry {
                        fingerprint,
                        completed: false,
                        cached: None,
                        expires_at: now + TTL,
                    };
                    return Reservation::Acquired(ReservationGuard {
                        key: key.into(),
                        store: self,
                    });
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

    /// Store the executed response against a reserved key.
    fn complete(&'static self, key: &str, cached: Option<CachedResponse>) {
        if let Some(mut e) = self.entries.get_mut(key) {
            e.completed = true;
            e.cached = cached;
        }
    }

    /// Purge expired entries (called opportunistically from the
    /// middleware — amortized O(n) on the sweep, no background task).
    fn sweep(&self) {
        let now = Instant::now();
        self.entries.retain(|_, e| now < e.expires_at);
    }
}

/// Hex alphabet for fingerprint rendering.
const HEX: &[u8; 16] = b"0123456789abcdef";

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

    match store().reserve(&key, fp) {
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
        store().complete(&guard.key, None);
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
    store().complete(&guard.key, Some(cached.clone()));
    let mut resp = Response::new(Body::from(cached.body));
    *resp.status_mut() = cached.status;
    if let Some(ct) = cached.content_type {
        resp.headers_mut()
            .insert(axum::http::header::CONTENT_TYPE, ct);
    }
    resp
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
