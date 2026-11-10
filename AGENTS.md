# AGENTS.md: ecom-engine

Shared Rust e-commerce engine. Workspace of **22 crates** (15 ecom/ops + 7 vendored kits) consumed by brand repos via git dependency.

## Crate Map

| Crate | What it owns | Depends on |
|-------|-------------|------------|
| `ecom-core` | Domain types, errors, money, IDs, pagination, BrandConfig |: |
| `ecom-auth` | Typed tokens, sessions, MFA, API keys, policy pipelines | ecom-core |
| `ecom-db` | Postgres repos, migrations, schema patches | ecom-core |
| `ecom-http` | Axum routes, middleware, ports, adapters, state, config, OpenAPI contract | all others |
| `ecom-identity` | Kiln ID: the ONE shared identity service (credentials, sessions, MFA, OAuth federation) across brand deployments | ecom-core |
| `ecom-import` | Merchant migration importer (G-AGENCY-01) | ecom-core |
| `ecom-docs-site` | Developer docs portal generator: engine markdown -> static HTML via docs-core | docs-core |
| `ecom-mcp` | MCP server: agent-facing catalog tools (`ecom-http` adapts `CatalogPort` onto it) | ecom-core |
| `ecom-wallet` | HD wallet (BIP32/39, BTC/ETH/SOL/Tron), WASM target |: |
| `ecom-email` | Resend client, Tera templates | ecom-core |
| `ecom-worker` | Background workers, job queue, invoice gen, email queue, event publisher | ecom-core, ecom-db, ecom-email, ecom-realtime, ecom-fulfilment, ops-dispatch |
| `ecom-realtime` | Topic hub, WS fan-out, Redis Streams bridge/consumer |: |
| `ecom-notify` | Push-notification port (FCM/APNs seam), log adapter |: |
| `ecom-fulfilment` | Fulfilment strategy port (shipment/dispatch/machine/locker/collection) |: |
| `ecom-import` | Import pipeline: 16 unit tests, no engine deps yet | ecom-core |
| `ops-dispatch` | Food-ops: riders, zones, CAS assignments, PostGIS-gated schema |: |
| `ops-devices` | Food-ops: device identity, command queue w/ reclaim, telemetry |: |
| `ops-vendor` | Food-ops: marketplace vendors, exact-decimal commission splits | ecom-core |
| `ops-service` | Trade-services: quotes, jobs, CAS state machine, gated schema (no chain migration: vertical-only tables, `ops-dispatch` tenancy) |: |

`ecom-http` is the top-level integration crate: it imports everything else.

The `ops-*` crates are food-ops verticals: their `apply_*_schema` fns are
invoked ONLY by binaries whose BrandConfig enables the `food_*` gates 
commerce brands carry neither the tables nor the PostGIS dependency.

## Build & Verify

```bash
# Required order: fmt → clippy → test
cargo fmt --check --all
cargo clippy --workspace -- -D warnings
cargo nextest run --workspace --lib --locked   # unit tests only (--lib skips integration)

# Single crate
cargo nextest run -p ecom-core --lib
cargo nextest run -p ecom-http --lib -- products  # filter by test name

# Release build (fat LTO, single codegen unit: slow but final)
cargo build --release --workspace --locked
```

**CI runs in `ghcr.io/wyattau/runner-images/rust-node:2.0.0`**: if your local toolchain differs, check that container for exact versions.

## Lint Configuration

Workspace-level in `Cargo.toml`:
- `clippy::all` = **deny**, `pedantic` = warn, `nursery` = warn
- `unsafe_code` = **deny** (no unsafe anywhere)
- `missing_docs` = warn (but `ecom-db` and `ecom-http` `#![allow(missing_docs)]`)

`module_name_repetitions`, `multiple_crate_versions`, `missing_errors_doc`, `must_use_candidate` are allowed.

## Testing

- **nextest** is the test runner (not `cargo test`). CI uses `--locked`.
- **insta** for snapshot tests (JSON + redactions). Snapshots live in `snapshots/` dirs.
- **proptest** for property-based tests (in `ecom-core`).
- **wiremock** for HTTP mock servers (in `ecom-http`).
- **`SQLX_OFFLINE=true`** is set in CI: no compile-time query checking is active (no `.sqlx/` cache exists; the engine uses runtime-checked queries only).
- Miri runs only on `ecom-core` (`cargo +nightly miri test -p ecom-core --lib`).

## Architecture: Ports & Adapters

Hexagonal architecture. Route handlers never touch repos directly:

1. **Port traits** (`ecom-http/src/ports.rs`): one `async_trait` per repo, mirrors repo method signatures.
2. **Adapters** (`ecom-http/src/adapters.rs`): thin wrappers that delegate to concrete repos.
3. **Repositories** (`ecom-db/src/repositories/`): SQLx queries, one file per entity.
4. **AppState** holds `Arc<dyn XxxPort>` for each port. Adapters are wired in `AppState::build_state()`.

When adding a new entity: create repo → port trait → adapter → add to `AppState` + `adapters.rs` + `ports.rs`.

## Database

- **SQLx** with Postgres. Migrations in `ecom-db/migrations/` (timestamp-prefixed; count grows: check `ls | wc -l`).
- `sqlx::migrate!("./migrations")` runs on startup via `ecom_db::run_migrations()`.
- **Schema patches** (`ecom_db::apply_schema_patches()`) run after migrations: emergency `IF NOT EXISTS` DDL for columns that migration checksum mismatches may have blocked.
- Materialized views exist (`mv_sales_velocity`, `mv_product_co_purchases`): refresh with `REFRESH MATERIALIZED VIEW CONCURRENTLY`.

### Migration naming

Timestamps: `1700000000_create_enums.sql`, `1700000021_enhance_reviews.sql`. New migrations must use a timestamp newer than the latest file.

### Schema drift runbook

If you see `column "X" does not exist` errors at runtime but the migration file exists in git, check `_sqlx_migrations`: the migration may not have been applied. See `docs/runbooks/pg-migration-drift-2026-07-18.md` for the full procedure.

## Money

**Always use `ecom_core::Money` (wraps `rust_decimal::Decimal`).** Never use `f64` for currency. `Money` provides `checked_add`, `checked_sub`, `percentage_of`, `from_pence`/`to_pence`.

## Error Handling

`CoreError` (`ecom-core/src/errors.rs`) is the unified error type. It implements `IntoResponse` for Axum: return it directly from handlers. Variants: `NotFound`, `Validation`, `Conflict`, `Unauthorized`, `Forbidden`, `BadRequest`, `Internal`. Maps `sqlx::Error::RowNotFound` → `NotFound`, unique violation `23505` → `Conflict`.

## Config

All env vars read once at startup via `clap::Parser` (`ecom-http/src/config.rs`). Custom `Debug` impl redacts secrets. Required: `DATABASE_URL`, `JWT_SECRET`. Optional with defaults: `PORT` (4000), `CORS_ORIGINS`, `SENTRY_DSN`, `WALLET_MNEMONIC`, `REDIS_URL`.

### Env vars NOT captured by Config

These are read ad-hoc via `std::env::var()` at runtime: NOT in the `Config` struct:
- `RESEND_API_KEY`, `EMAIL_FROM`, `EMAIL_FROM_NAME`, `RESEND_API_URL`, `EMAIL_BCC` (`ecom-email/src/client.rs`)
- `OTEL_EXPORTER_OTLP_ENDPOINT` (`ecom-http/src/telemetry.rs`)
- `REDIS_URL` in worker fallback (`ecom-worker/src/job_queue.rs`)

If adding new env vars, prefer the `Config` struct for consistency.

## Feature Flags (Cargo features)

`ecom-http` has optional Redis features:
- `redis-cache`: Fred-based cache
- `redis-queue`: deadpool-redis job queue
- `redis-rate-limit`: deadpool-redis rate limiting

`ecom-wallet` has `wasm` feature for browser/WASM target (cdylib crate type).

## Services

`ecom-http/src/services/` contains domain services that live between routes and ports:
- `stock_service.rs`: FIFO batch stock reservation with atomic decrement
- `batch_service.rs`: Batch lifecycle management
- `fraud_engine.rs`: Points-based fraud scoring (thresholds: low <30, medium 30-59, high ≥60)

## Workers

`ecom-worker` exports the background worker modules (count grows: check `src/*.rs`). **Workers are NOT started by this workspace**: brand repos `tokio::spawn(worker.run())` in their main binary. Each worker has a `Config` struct with `interval_secs` and a `run()` method using `tokio::time::interval`.

Key workers: `payment_poller` (60s), `subscription_worker` (5min), `abandoned_cart_worker` (1h), `invoice_generator`, `email_queue`, `job_queue` (Redis-backed with retry + dead letter).

## Streaming

`GET /api/v1/payments/{id}/stream`: SSE endpoint. Polls payment DB every 5s, emits `status` events on state change. Uses `async_stream::stream` + `axum::response::sse`.

## Code Style

- Rust edition **2024**, `rust-version = "1.85"`.
- `.rustfmt.toml`: `style_edition = "2024"` only.
- `deny.toml` enforces license allowlist (no copyleft in deps) and ignores two known advisory false positives.
- `time` crate pinned to `=0.3.49`: cookie 0.18.1 breaks with 0.3.50+. Do not upgrade without checking axum-extra compatibility.

## CI Pipeline (Forgejo)

`lint` → `test` → `build` (release). Parallel jobs: coverage (tarpaulin), miri, semgrep, typos, security (audit + deny), udeps. Coverage, miri, semgrep, typos, udeps and the cargo-audit step are `continue-on-error: true` (advisory). Gating: lint, unit tests, `test-integration` (live Postgres), `fresh-chain`, `deny`, release build.

> **⚠️ CI STATUS (2026-11-07): runners restored; 28G free on cachyos after reclaiming 31G of stale staging/data (archived to truenas `pool_HDD_x2:/archive/cachyos-2026-11/`).**
> The `kp-ecomm` Forgejo runner (cachyos desktop, systemd `forgejo-runner@kp-ecomm`) was
> restored (connection declared in `/opt/forgejo-runners/kp-ecomm/daemon.yml` via
> `server.connections`; Forgejo runner v12 deprecates registration: provision runners
> through the admin API) and it immediately drained the estate-wide job backlog
> correctly (homebite Fresh-DB chain, ecom-engine Miri/Semgrep/audit/typos/udeps).
> It then got PAUSED: cachyos root hit 100% (3.4G -> 0 free at ~10GB/hour) while the
> runner drained queued heavy-Rust jobs; every job failed on ENOSPC image pulls (the
> real September failure mode). Stopping the runner stabilized the disk at ~5G free.
> The box runs production containers (kp-api, homebite-*, tachyon-postgres): disk-full
> there would wedge them. Verified 2026-11-06/07 via balance ladder (d5, d50, d90,
> d95: relocated 16 chunks, ~4G reclaimed) and qgroup accounting: the disk is
> genuinely full of real compressed data (~84GiB stored = ~137GiB logical; no btrfs
> bloat). Recovery needs a human decision on cachyos: the biggest named reclaimables
> are `/home/wyatt/tachyon-staging` (18G) and `/home/wyatt/ferro-data` (13G), or
> move the runners off the desktop to a dedicated host. Per-brand runners
> (`general`, `questhive`, `peptide-web`, `kp-ecomm` id 122) remain offline. The
> authoritative gate is still LOCAL. Do not re-enable the runner until cachyos has
> >= 30GB free.

## Test Inventory (per-crate lib test count)

**These numbers are enforced, not maintained by hand.** `scripts/gate.sh` has
an `inventory` phase that measures every crate with one
`cargo nextest list --workspace --lib` and **fails the gate** if this table
disagrees. The table drifted three separate times before that existed
(`ecom-core` 227 vs 209, `ecom-worker` 138 vs 139, `ecom-realtime` 9 vs 7).
If you add or delete a test, fix this table in the same commit or the gate will
catch you.

| Crate | lib tests | Crate | lib tests |
|---|---|---|---|
| `ecom-http` | 282 | `ops-devices` | 16 |
| `ecom-identity` | 2 | | |
| `ecom-import` | 16 | | |
| `ecom-core` | 272 | `ecom-wallet` | 17 |
| `ecom-worker` | 152 | `ops-dispatch` | 10 |
| `ecom-db` | 81 | `ecom-realtime` | 7 |
| `ecom-email` | 60 | `ops-vendor` | 8 |
| `ecom-auth` | 34 | `ecom-identity` | 2 |
| `ecom-mcp` | 43 | `ecom-notify` / `ecom-fulfilment` | 1 / 1 |
| `ops-service` | 45 | | |

**1027 lib tests total** (re-measured 2026-11-01: ecom-db 76 -> 81; the
previous headline of 1010 disagreed with its own rows, which summed to
1022: the exact drift the inventory phase exists to catch), per-crate verified by the
gate's inventory phase, plus the 12-test MCP protocol suite
(`crates/ecom-mcp/tests/protocol.rs`, run separately: it needs the `testing`
feature and is not part of `--lib`), plus integration tests: `fresh_chain`,
`brand_chain`, `refund_caps` + `embedding_staleness` + `order_lifecycle`
+ `invoice_numbers` (live money-, search-, lifecycle-, and compliance-
safety invariants, run in the gate's chain-tests phase), the
property-mirror suites (`refund_ledger_props`, `commission_props`,
`stock_fifo_props`, `allowance_gate_props`, `property_tests`), and the homebite E2E suite (43
pass; the Stripe test-mode probe needs `STRIPE_SECRET_KEY` exported: the
documented user-side pending item).

Weakest coverage: `ecom-identity` (M2, young) and the one-liner port crates 
expected, not alarming. `ecom-http` carries the integration surface.

## Gotchas

- The `time` crate pin (`=0.3.49`) is intentional: see workspace `Cargo.toml` comment.
- `ecom-db::run_migrations()` swallows checksum-mismatch and lock-timeout errors: these are non-fatal in production due to concurrent deploys.
- `ecom-db::apply_schema_patches()` is a large `IF NOT EXISTS` DDL list: it's a safety net, not the primary migration path.
- Route file: `ecom-http/src/routes/mod.rs` has 805 lines of route registration. Use `grep` to find where a handler is mounted.
- `ecom-wallet` compiles to both `cdylib` (WASM) and `rlib` (native): don't break the WASM target.
- Brand repos depend on this workspace via git. Breaking changes here break downstream.
- **Hexagonal boundary: resolved (Q2 quality pass)**: the 46 `Repo::new()` call sites in routes were migrated to port accessors on `AppState` (`delivery_run_repo()`, `vendor_repo()`, `rider_profile_repo()`, `menu_item_ops_repo()`, plus existing accessors). Accepted exceptions: `admin_orders.rs` PDF invoice helper constructs `OrderRepo` for one un-ported query, and `emails.rs` uses `EmailSuppressionRepo` directly. New code MUST use accessors, not `Repo::new()`. BacsDd/Creator use concrete-repo accessors on AppState (single construction, no trait: their method surfaces are small and internal).
- **Two ID macros, one mechanism**: `newtype_uuid!` (`types.rs`, v7/`Uuid::now_v7()`, adds `Ord`, by-ref `as_uuid`) and `define_id!` (`ids.rs`, v4/`Uuid::new_v4()`, adds `From<&$name>`). Both are reconciled on the estate's `typedids::TypedId` derive (=0.1.0; derive 0.1.2): the derive owns `parse`/`nil`/`is_nil`/`Display`/`From<Uuid>`/`Into<Uuid>`; each macro keeps its own `new()` (ID-version policy), serde, `sqlx` transparent, ordering, and `FromStr`. New ID types use whichever macro fits; never hand-impl what the derive already covers.
- **~25 `unwrap()` instances tracked as debt**: `unwrap_used = "deny"` and `indexing_slicing = "deny"` are commented out in workspace `Cargo.toml` (line 167). Don't add more. Fix existing ones when touching those files. (Note: ~3 in production code, ~22 in tests.)
- **Agent surface (`ecom-mcp`) is read-only by design**: three tools
  (`search_products`, `get_product`, `suggest`), no cart and no payment
  authority. ACP's write half needs delegated payment tokens: do not add a
  checkout tool to a read-only seam without a fraud posture first. Prices are
  serialized as strings (the `Money` rule extends to agent-visible output),
  absent fields are omitted rather than nulled, and failures are *tool-level*
  errors with a readable `{error, message}` body, not protocol rejections.
  `rmcp` is exact-pinned (`=3.5.0`): it releases weekly and
  CVE-2026-63128 (stateful Streamable HTTP) was unfixed before 2.0.0. See
  `docs/AGENTIC_COMMERCE.md`.
- **Test both sides of any protocol seam.** The MCP round-trip suite
  (`crates/ecom-mcp/tests/protocol.rs`) drives a real `rmcp` client over an
  in-memory duplex; it caught a missing `#[tool_handler]` that 39 passing
  unit tests missed entirely (server advertised tools, served none).
- **`pg_try_advisory_lock` is SESSION-scoped**: taking one through a
  `PgPool` and releasing it through the same `PgPool` can lock one backend and
  unlock another, leaving the lock held forever: every later boot then fails
  with "held by another instance" until the process exits. `run_brand_migrations`
  had exactly this bug (found by `brand_chain` on its third call in one
  process); it now acquires one connection and holds it for the lock's whole
  lifetime. **Any advisory lock in this engine must pin a connection.**
- **ACP payment allowances** (`ecom_core::allowance`): a value type bounding a
  delegated payment credential: `one_time` reason, `max_amount` cap, currency,
  checkout-session and merchant binding, hard expiry. `Allowance::check` is the
  only enforcement point and fails closed. It is a *value*, not a capability:
  nothing can spend one, there is no PSP wiring. ACP's `max_amount` is a bare
  integer, so `from_acp_minor_units` requires an explicit scale rather than
  inferring one (4200 pence is not 4200.00). Do not wire it to a live payment
  path without a fraud posture: see `docs/ENGINEERING_LOOP.md` Cycle 2.
- **RRF (`ecom_core::rrf`) is built and tested but unused.** It fuses ranked
  lists by `1/(k + rank)` and ignores raw scores, which is the only way to
  combine tsvector (unbounded) with cosine (`[-1,1]`). The engine already has
  *both* retrievers: `products.embedding vector(384)` with an ivfflat cosine
  index (migration `1790000137` + its boot-patch twin) and the trigram path 
  but `GET /api/v1/search/dishes` runs semantic **or** trigram, never both. So
  RRF has two real lists available and nothing combines them. That is the
  Cycle 4 work. Until then, `ecom_core::rrf` is dead code with a test suite
  (that is deliberate: the degradation tests pin behaviour a fused route will
  rely on), and the honest description of the search stack is "one retriever at
  a time", not "hybrid".
- **`ApiKeyPort` is dead code**: Defined in `ports.rs` but has no adapter, no AppState field, no routes. Don't use it as a reference for new ports.

## Schema Hygiene (two paths that must converge)

Schema reaches databases via TWO paths and both must produce the same objects:

1. **Migration chain** (`crates/ecom-db/migrations/`): authoritative on FRESH databases.
2. **Boot patches** (`ecom-db/src/lib.rs::apply_schema_patches`): authoritative on LONG-LIVED databases (prod), where the sqlx chain stalls at the `1700000020` checksum mismatch and aborts before running anything newer.

**Rules:**
- Every new migration with DDL **must** ship its boot-patch twin in the same commit (the `fresh-chain` CI job + `crates/ecom-db/tests/fresh_chain.rs` enforce convergence).
- sqlx migration files are **up-only, executed whole**: never paste a "Down" section into them (a pasted Down block in `1700000053` self-reversed the migration and broke fresh DBs at `1700000054`).
- Watch migration **ordering**: a file consuming `promo_codes`/`store_credit_transactions`/`dispatch_zones`/`invoice_number`/`constituents` runs BEFORE those creators; `1749999999_fresh_chain_dependency_tables.sql` pre-creates them idempotently: extend it rather than renumbering applied migrations.
- Boot-patched marketplace tables: `locker_sites`, `delivery_runs`, `delivery_run_stops` (order INSERT and courier endpoints hard-require them). Genuinely food-ops-only tables (`rider_profiles`, `dispatch_zones` beyond the FK stub, device/telemetry) stay unpatched: commerce binaries never query them.
- `scripts/check-schema-drift.sh` audits any live database (read-only) against the object manifest: `DATABASE_URL=... ./scripts/check-schema-drift.sh`.

## Gotchas (build/deps)

- NEVER run bare `cargo generate-lockfile` in downstream brand repos when bumping the engine pin: it silently bumps transitive deps and can break the Docker build (tinyvec 1.13 broke cargo-chef with "cannot find macro vec"). After any lockfile regen, check `git diff Cargo.lock` for unrelated bumps and pin them back (`cargo update -p <pkg> --precise <old>`).

## Crypto payment verification (payment_poller)

- Supported & customer-exposed: ETH/ERC-20 (mainnet, Base, Arbitrum), quoted
  in Decimal against live FX. BTC/L-BTC code paths are real but disabled in
  brand.toml; SOL/TRON checkers exist but create_payment rejects them
  (honest gating, not stubs).
- The poller confirms payments itself (mark_paid_by_payment_id_if_pending)
  and fires the crypto side-effect set: loyalty, referral mint, creator
  commission, AND the 10% crypto cashback. As of the hook registry, that
  set is **structurally shared, not copy-pasted**: both the poller and
  payment_pipeline iterate the same `PaymentConfirmedHook` list (brands
  register via `AppState::set_payment_hooks` / `PaymentPoller::
  with_payment_hooks`): adding a perk means adding one hook, never
  editing two call sites. The spec's `Omni.Payment::effectsFor` is the
  model of this registry.
- FX quoting is worker-first (`fetch_rate_from_worker`, Cloudflare 
  reachable from every deployment); CoinGecko/Binance/Kraken are fallbacks.
  `is_fallback_rate` makes payment creation FAIL CLOSED when only the
  hardcoded fallback is available: never quote it (observed £1460 vs
  £1820 real ≈ 24% misprice).
- ETHERSCAN_API_KEY: unset = keyless 1 req/5s public tier; payment checks
  then report inconclusive under load (by design: never guess), and the
  7-day late-payment sweep self-heals expired-but-paid orders.

## Worktree convention (two-agent checkout)

- `ecom-engine/` (main checkout, branch `main`): verticals/food-ops work.
- `ecom-engine-kp/` (worktree, branch `kp-main`): Kingston-backend work
  (hooks, brand-layer support). Push with `git push origin kp-main:main`.
- Never run `git add -A` blindly: two agents may both have uncommitted
  work in flight. Commit only staged, intentional files.

## CI cargo caches (self-hosted runners)

- Per-job volumes: `/opt/ci/cargo/registry-<job>` (CARGO_HOME registry)
  and `/opt/ci/cargo/target-<job>` (CARGO_TARGET_DIR). Pre-created on the
  runner host with `a+rwX`: jobs execute as uid 1000, root-owned mounts
  cause cargo `Permission denied` exit 101.
- Registry volumes are PER-JOB: a shared registry raced crate unpacks
  across parallel jobs (`.cargo-ok File exists`).
- rust-toolchain.toml pins 1.96; rustup inside jobs syncs the channel on
  first use (network needed once per prune).

- Lint job runs clippy with `CARGO_HOME` on the per-job volume; first run after image prune re-syncs the 1.96 toolchain.
