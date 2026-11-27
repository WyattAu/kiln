# WyattAu Estate Dogfooding Map: engine seams

The `WyattAu` GitHub estate (234 repos, 142 Rust crates as of
2026-11-22, actively published to crates.io) is first-party tooling.
This map records which estate crates the engine uses today, which seams
should adopt them next, and why the seams that deliberately DON'T are
correct as-is.

Cross-crate proof of composition lives in `estate-integration` (GitHub),
which files honest per-crate findings back to the estate: read its
"Integration findings" before adopting any kit.

## Adopted from crates.io (exact-pinned registry deps)

All seven former `crates/vendor/` snapshots were dissolved when their
published versions superseded them; the engine consumes them from
crates.io with `=x.y.z` pins in `[workspace.dependencies]`.

| Kit | Pin | Engine use |
|---|---|---|
| `blobkit` | =0.4.2 | Storage backends (`ecom-http/src/storage.rs`) |
| `media-kit` | =0.2.1 | Image processing/CDN variants |
| `webhookkit` | =2.2.4 | Webhook signature verification (Stripe et al.) |
| `healthkit` | =1.3.1 | Health check registry |
| `decimal-money` | =1.1.1 | Monetary math alongside `ecom_core::Money` |
| `loop-retry` | =0.1.1 | Retry wrappers |
| `geo-kit` | =1.1.1 | Geocoding/geo utilities (multi-city dispatch) |

## Adopted in this commit

| Crate | Version | Engine seam |
|---|---|---|
| `oauth-toolkit` | **=0.2.2** (exact-pinned, estate discipline) | `ecom-identity`: CSRF + opaque one-time tokens (`crypto::generate_opaque_token`). Milestone 3 builds the OIDC provider on its `pkce` (server-side RFC 7636 verify), `oidc` (discovery) and `oidc_validator` (JWKS) modules. |

| `salting` | `ecom_auth::password` | Only if the current argon2id parameters drift from estate defaults; scheme parity with existing hashes is the gate. |

## 2026-11-22 estate growth sweep

The estate doubled in three weeks (136 → 234 repos; ~30 → 142 Rust
crates; ~20 new publishes on Nov 20-22 alone). Every new published
crate was mapped against an engine seam. Verdicts below; adoption
executes in risk order across later sessions, gated on the founder
lanes (no hot-path swaps before the first production deploy).

### Evaluated this session (2026-11-21 security pass + dogfood audit)

| Crate | Verdict | Detail |
|---|---|---|
| `throttle-kit` 3.0.0 | **DECLINED, upstream fixed** | Both in-memory backends carried the bare-DashMap clone-per-request no-op (same class as the engine limiter's HIGH, fixed `ff573a6`) and the sliding window lacks an entry bound. Arc fix + clone regression test contributed upstream (`8e37bf2`/`723f20d`/`5b80978`, version-bumped 3.0.1). **REVISIT when 3.0.1 publishes to crates.io** (repo-side; crates.io release flow pending): port the engine contract (per-IP+path keys, XFF walk, admin tier, health bypass, entry bound) into tests, then swap. |
| `crawlkit-engine` 2.0.0 | **DECLINED on scope** | Published (the old relative-path blocker is gone) but it is a 28-analyzer crawler/client; `ecom-import::discover` needs one sitemap-loc parser. Revisit if import grows full-site SEO analysis. |
| `tamper-audit` 0.2.3 | **PLANNED, post-first-deploy** | Tamper-evident SHA-256 chain beats the hand-rolled audit module; migrating audit data pre-money wants a dual-write cutover. |

### New publishes vs engine seams (verdicts)

| Crate | Engine seam | Verdict |
|---|---|---|
| `worker-kit` 0.3.2 | `ecom-worker`: 42 worker files | **ADOPTED (scoped)** — clickhouse sink migrated (was the one genuinely hand-rolled-worse worker: no shutdown, no lock, no jitter; live-probed `c496ce6`). The other workers already run on the crate's `Shutdown` abstraction + `worker_lock` distributed locking — swapping those to worker-kit jitter/status is churn without user gain (metrics-kit precedent). worker-kit is the pick for NEW workers. |
| `shutdown-kit` 0.3.3 | brand template already uses `axum_stack::shutdown_signal()`; `ecom-identity` hand-rolls `ctrl_c` | **PLANNED (trivial)** — finish the sweep in the hand-rolled binaries. |
| `axum-stack` 1.0.0 | brand template: cors, request-id, shutdown ✓ | **PARTIALLY ADOPTED** — remaining: engine-internal binaries still hand-roll request-id/CORS (correlation_id.rs). Consolidate opportunistically. |
| `webauthn-kit` 1.0.0 | `ecom-auth` uses `webauthn-rs 0.5` | **PLANNED, HIGH swap risk** — challenge/session serialization compat (`danger-allow-state-serialisation` is load-bearing); dual-run required before cutover. |
| `tokenkit` 1.0.1 | `ecom-auth` uses `jsonwebtoken 9.3` | **GATED** (existing map row): only for the OIDC M3 id_token; `/auth` compat tokens stay the exact `ecom_auth` JWT dialect. Estate finding on flattened errors still applies. |
| `salting` 2.0.1 | `ecom_auth::password` uses `argon2 0.5` | **GATED** (existing map row): scheme parity with existing PHC hashes is the gate; a mismatch locks out every user. Dual-verify on a scratch DB first. |
| `validkit` 1.3.3 | `validator 0.20` derive | **PLANNED** — incremental, per-endpoint; new endpoints use validkit, old ones migrate opportunistically. |
| `api-paginate` 0.2.0 | hand-rolled LIMIT/OFFSET in every repo | **PLANNED** — new list endpoints adopt; hottest lists migrate last (order list is the public hot path). |
| `testkit` 0.2.2 | hand-rolled test DB/HTTP/auth helpers | **PLANNED (dev-only, zero prod risk)** — adopt for new tests; migrate suites opportunistically. |
| `ws-kit` 1.0.1 | `ecom-realtime` Hub + redis_stream | **EVALUATE** — Hub already has Redis streaming; ws-kit adds typed rooms + heartbeat. Needs a design pass before touching the realtime plane. |
| `api-types` 0.1.2 | `ecom_core::ApiResponse` | **DECLINED** — the ApiResponse JSON shape is the public contract every client and the storefront depend on; api-types' shapes differ. Contract break for zero user gain. |
| `config-kit` 1.0.0 | `ecom_http::config` + brand.toml loader | **GATED** (existing map row): blocked until hot-reload semantics for feature overrides are decided. Version fact updated (0.1.1 → 1.0.0). |
| `outbox-kit` 0.2.2 | `ecom-worker::event_publisher` | **GATED** (existing map row): breaker `timeout`-feature unification finding — re-check against breaker =2.0.2 (now adopted). |
| `poolkit` 0.1.3 | raw `sqlx::Pool` construction | **EVALUATE** — health-check wrapper is nice; the engine's pool setup is small. Low priority. |
| `api-paginate` 0.2.0 (`paginate` repo) | hand-rolled LIMIT/OFFSET in every list endpoint | **DEFERRED to a platform-wide pagination-consistency pass** — the value is envelope consistency across ALL lists + every frontend consumer + the OpenAPI contract; a keel-local swap touches 3 endpoints and leaves 30 inconsistent. New list endpoints may use it opportunistically. |
| `telemetry-init` 1.0.1 + `otelkit` | brand template already calls `otelkit::init` | **ADOPTED (template)** — the "otelkit init refused" boot line is its no-OTLP fallback; expected in dev. |
| `siegekit` | manual security probes | **PLANNED** — authorized-testing automation over crawlkit; use for the next security pass's live checks instead of hand-built curl batteries. |
| `scim-kit` 1.0.0, `tantivy-helper` 0.3.1, `sheet-*`, `actor-kit`, `crdts-kit`, `shm-rings`, `slab-pool`, `uds-kit`, `uring-kit`, `shared-state`, `sieve-kit`, `simd-tokenizer` | no engine seam today | **No action** — domain-specific or infrastructure for problems the engine does not have. |

### New estate: accounting + tax stack (commerce-adjacent, big)

`ledger-kit` 1.0.2 (double-entry, outbox-backed), `pay-kit` 0.1.4
(webhooks → settled ledger entries, Stripe/GoCardless), `recon-kit` +
`statement-ofx`/`statement-camt` (bank reconciliation), `report-kit`
(trial balance, aging), `ap-kit`, `vat-return`/`vat-mtd` (HMRC Making
Tax Digital bridge)/`vat-rules`, `sales-tax` 0.2.1 (US, nexus-gated),
`accounting-api`. **PLANNED as its own lane** — this is a feature
integration (the engine's invoices/payments settling into a real
ledger; UK VAT return filing for the KP brand; HMRC MTD is a direct
KP-relevant capability), not a refactor. Deserves its own design doc
before any code; sequenced after the founder lanes open the KP brand
(billing taxes on real transactions make the VAT work concrete).

### ### Registry-of-record sweep (2026-11-22, estate.yml: 307 repos, 226 published crates)

Statuses from the registry (`core` = composition-proven by an
estate-integration suite — safest adoption; `support` = published,
not yet composed). New verdicts beyond the table above:

| Crate(s) | Status | Engine seam | Verdict |
|---|---|---|---|
| `mailkit` 0.x (5 providers + queue, send-layer) | **core** | `ecom-email`: 2 hand-rolled provider adapters (Resend/Brevo) + retrieve_html (admin email preview) + 2,237-line template engine + unsubscribe | **DEFERRED** — mailkit is send-only; it lacks retrieval, so the swap regresses the admin email preview. **Trigger: the next new email provider requirement** — implement it as a mailkit provider and migrate the send layer then; templates/unsubscribe stay in ecom-email regardless. |
| `fetch-kit` + `resilient-fetch` | **core** | ~6 hand-rolled `reqwest::Client` sites | **ADOPTED (2 of ~6 seams)**: ecom-import discover (2026-11-24) and admin_osint recon+DoH+crt.sh (2026-11-24, `9bda57a`) now ride fetch-kit =0.2.3 with retries. Remaining seams: webhook dispatcher (kept - its own 6-stage backoff is the better delivery model), campaigns (ecom-email send path), health probes (trivial). |
| `worker-kit` | **core** | 37 `loop` sites | **PLANNED, top of queue** (row above). |
| `invoice-kit`, `ledger-pg`, `fx-kit`, `group-kit` | **core** (fx/group/invoice) / support (ledger-pg) | accounting lane | **Strengthens the accounting design lane**: invoices, a Postgres ledger backend, FX, and group accounting all have composition-proven crates. Design doc covers the seam map. |
| `policy-kit` | **core** | role checks (`RequireAdmin`, roles text column) | **EVALUATE** — Cedar-backed RBAC vs a roles column; only worth it if multi-tenant roles grow (K5). |
| `i18n-kit` (BCP 47, fallback chains, pluralization) | support | 11-locale storefront catalogs | **EVALUATE** — the storefront's locale catalogs are hand-rolled; adopt at the next locale addition, not before. |
| `flag-kit` | support | `FeatureFlags` in brand config | **EVALUATE** — brand.toml flags are config-file-scoped; flag-kit is runtime flags. Different problems today. |
| `eventbus-kit` | support | domain_events + outbox | **GATED** behind the outbox-kit row (same estate finding). |
| `edureel` | personal/product | none (Astro+SolidJS sibling venture, scaffold) | Noted — same frontend stack, no engine impact. |

Keel Lane-2 tooling statuses: `outreachkit` support (app repo, no
published crate), `contact-miner` support (published), `siegekit`
support. All usable from source or crates.io; adoption is campaign-side,
not engine-side.

**Live-pipeline findings (2026-11-27)**: the campaign pipeline ran
end-to-end on real data (deep-crawl of our own storefront -> harvest ->
export -> campaign gates -> lead store -> drafts). Search-engine
discovery is degraded from datacenter IPs (brave timeouts, bing
zero-results — the crate's documented arms-race); the reliable path is
curated target URLs + `deep-crawl`, which needs no search engine. One
upstream finding for contact-miner: vendor-support emails harvested
from CDN/footer links (support@cloudinary.com et al) pass the gates —
a vendor-domain skip list is needed in the store or gates layer.

### Corrections to this map

- webhookkit pin fact updated: manifest is `=2.2.4` (2.2.3 does not
  compile against hmac 0.13) — the adopted-table row said 2.2.0.
- Rate limiter incident: the hand-rolled limiter's HIGH (per-request
  no-op) is documented in the security pass
  (janus_docs docs/security-pass-2026-11.md) with regression pins in
  both repos; the throttle-kit evaluation above inherits that contract.

## Planned adoption (seam + trigger)

Latest published versions verified 2026-10-03 against crates.io
(idempotency-kit 0.1.0, outbox-kit 0.2.2, config-kit 1.0.0, metrics-kit
0.2.0, percentile-kit 0.1.0, chaos-kit 0.1.1, crawlkit 0.5.0).

| Crate | Engine seam | Trigger / notes |
|---|---|---|
| `tokenkit` 0.4.x | `ecom-identity` M3 | Mints the OIDC `id_token` (JWKS, key rotation, revocation features). **Not** used for the `/auth` compat tokens: those must stay the exact `ecom_auth` JWT dialect brand middleware already validates. Known estate finding: errors flatten to `DecodingFailed`: needs an upstream fix before expiry-aware revocation UX. |
| `outbox-kit` | `ecom-worker` `event_publisher` + `domain_events` | The publisher is a hand-rolled transactional outbox; `outbox-kit` adds breaker-aware backoff + replay-after-restart. Estate finding: incompatible with breaker's `timeout` feature (graph-wide unification): adopt only with the wildcard-match fix. |
| `idempotency-kit` | `ecom-http` `redis-idempotency` feature | BLAKE3-scoped keys + TTL claims + replay; evaluates as a replacement for the hand-rolled reservation store. |
| `metrics-kit` | ~~`GET /metrics` (new)~~ **Superseded** | The engine already ships a complete registry (`ecom-http/src/metrics_registry.rs`, `prometheus` crate) with HTTP/order/payment/email/db/process families and normalized paths; `/api/v1/metrics` is admin-gated. `metrics-kit` remains the pick for NEW greenfield kits; migrating the engine registry would churn series names for zero user gain. |
| `config-kit` | `ecom-http::config` + `brand.toml` loader | `load_strict` names unknown keys (kills brand.toml typo class); `Sensitive<String>` redaction; file→env→override ladder unifies the clap/env split. Blocked until hot-reload semantics for feature overrides are decided. |
| `chaos-kit` | `ecom-worker`/`ecom-realtime` tests | Deterministic fault injection; needs the one-line `From<Infallible>` bridge for axum layers (estate finding). |
| `percentile-kit` | CI perf gates | Requires criterion `estimates.json` bootstrap output: wire into `scripts/bench-baseline.sh` first. |
| `salting` | `ecom_auth::password` | Only if the current argon2id parameters drift from estate defaults; scheme parity with existing hashes is the gate. |

## Deliberately NOT adopted

- `actor-kit`: the worker fleet's `tokio::spawn` + interval + lock
  pattern is consistent and audited; a supervision-tree rewrite is
  H-tier risk for zero user-visible gain.
- `oauth-toolkit` for the compat surface tokens: wire parity with the
  existing `ecom_auth` dialect IS the milestone-2 contract; mixing two
  JWT dialects would break every brand middleware.

## Joining estate-integration

The engine is Forgejo-private; `estate-integration` is GitHub-only by
design. If engine crates are ever published, add an `ecom-engine` suite
wiring `healthkit` + `webhookkit` + `blobkit` through a real checkout
flow: that is the composition proof the estate expects.
