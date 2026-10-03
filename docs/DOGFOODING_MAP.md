# WyattAu Estate Dogfooding Map — engine seams

The `WyattAu` GitHub estate (136 repos, ~30 Rust kits, actively published
to crates.io) is first-party tooling. This map records which estate crates
the engine uses today, which seams should adopt them next, and why the
seams that deliberately DON'T are correct as-is.

Cross-crate proof of composition lives in `estate-integration` (GitHub),
which files honest per-crate findings back to the estate — read its
"Integration findings" before adopting any kit.

## Adopted from crates.io (exact-pinned registry deps)

All seven former `crates/vendor/` snapshots were dissolved when their
published versions superseded them; the engine consumes them from
crates.io with `=x.y.z` pins in `[workspace.dependencies]`.

| Kit | Pin | Engine use |
|---|---|---|
| `blobkit` | =0.4.2 | Storage backends (`ecom-http/src/storage.rs`) |
| `media-kit` | =0.2.1 | Image processing/CDN variants |
| `webhookkit` | =2.2.0 | Webhook signature verification (Stripe et al.) |
| `healthkit` | =1.3.1 | Health check registry |
| `decimal-money` | =1.1.1 | Monetary math alongside `ecom_core::Money` |
| `loop-retry` | =0.1.1 | Retry wrappers |
| `geo-kit` | =1.1.1 | Geocoding/geo utilities (multi-city dispatch) |

## Adopted in this commit

| Crate | Version | Engine seam |
|---|---|---|
| `oauth-toolkit` | **=0.2.2** (exact-pinned, estate discipline) | `ecom-identity`: CSRF + opaque one-time tokens (`crypto::generate_opaque_token`). Milestone 3 builds the OIDC provider on its `pkce` (server-side RFC 7636 verify), `oidc` (discovery) and `oidc_validator` (JWKS) modules. |

## Planned adoption (seam + trigger)

Latest published versions verified 2026-10-03 against crates.io
(idempotency-kit 0.1.0, outbox-kit 0.2.0, config-kit 0.1.1, metrics-kit
0.2.0, percentile-kit 0.1.0, chaos-kit 0.1.1, crawlkit 0.5.0).

| Crate | Engine seam | Trigger / notes |
|---|---|---|
| `tokenkit` 0.4.x | `ecom-identity` M3 | Mints the OIDC `id_token` (JWKS, key rotation, revocation features). **Not** used for the `/auth` compat tokens — those must stay the exact `ecom_auth` JWT dialect brand middleware already validates. Known estate finding: errors flatten to `DecodingFailed` — needs an upstream fix before expiry-aware revocation UX. |
| `outbox-kit` | `ecom-worker` `event_publisher` + `domain_events` | The publisher is a hand-rolled transactional outbox; `outbox-kit` adds breaker-aware backoff + replay-after-restart. Estate finding: incompatible with breaker's `timeout` feature (graph-wide unification) — adopt only with the wildcard-match fix. |
| `idempotency-kit` | `ecom-http` `redis-idempotency` feature | BLAKE3-scoped keys + TTL claims + replay; evaluates as a replacement for the hand-rolled reservation store. |
| `metrics-kit` | ~~`GET /metrics` (new)~~ **Superseded** | The engine already ships a complete registry (`ecom-http/src/metrics_registry.rs`, `prometheus` crate) with HTTP/order/payment/email/db/process families and normalized paths; `/api/v1/metrics` is admin-gated. `metrics-kit` remains the pick for NEW greenfield kits; migrating the engine registry would churn series names for zero user gain. |
| `config-kit` | `ecom-http::config` + `brand.toml` loader | `load_strict` names unknown keys (kills brand.toml typo class); `Sensitive<String>` redaction; file→env→override ladder unifies the clap/env split. Blocked until hot-reload semantics for feature overrides are decided. |
| `chaos-kit` | `ecom-worker`/`ecom-realtime` tests | Deterministic fault injection; needs the one-line `From<Infallible>` bridge for axum layers (estate finding). |
| `percentile-kit` | CI perf gates | Requires criterion `estimates.json` bootstrap output — wire into `scripts/bench-baseline.sh` first. |
| `salting` | `ecom_auth::password` | Only if the current argon2id parameters drift from estate defaults; scheme parity with existing hashes is the gate. |

## Deliberately NOT adopted

- `actor-kit` — the worker fleet's `tokio::spawn` + interval + lock
  pattern is consistent and audited; a supervision-tree rewrite is
  H-tier risk for zero user-visible gain.
- `oauth-toolkit` for the compat surface tokens — wire parity with the
  existing `ecom_auth` dialect IS the milestone-2 contract; mixing two
  JWT dialects would break every brand middleware.

## Joining estate-integration

The engine is Forgejo-private; `estate-integration` is GitHub-only by
design. If engine crates are ever published, add an `ecom-engine` suite
wiring `healthkit` + `webhookkit` + `blobkit` through a real checkout
flow — that is the composition proof the estate expects.
