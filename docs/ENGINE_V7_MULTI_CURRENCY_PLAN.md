# Engine-side v7 Multi-Currency Plan — Parallel Plan

**Repo:** `/home/joshua/Dev/ecom-engine` (workspace of 6 crates)
**Source plan:** [FENA_MULTI_CURRENCY_REPORT.md (v7)](https://github.com/Kiln/ecom-engine) — the customer-side FX consensus
**Crystal-ball upstream:** /home/joshua/Dev/kp_ecom/docs/FENA_MULTI_CURRENCY_ENGINE_PR.md (the file this plan executes)
**Status:** v7 execution in progress; Phase 1 (migrations + scaffold) drafted, subsequent phases unfilled pending review.
**Override:** This workspace normally forbids direct edits from brand consumers. The 2026-08 entry in `/home/joshua/Dev/ecom-engine/AGENTS.md` (Agent override log) documents the explicit, scoped permission for this work.

---

## TL;DR (consensus reality, repeated for context)

Customer-side FX, not merchant-side rails. The customer's wallet app (Revolut / Wise) does the conversion. KP's orders always settle in **GBP** at our UK bank via Fena Open Banking → UK Faster Payments → Zempler Bank. Best-effort display rates in EUR / USD / SEK are held server-side; **a 30-minute FX lock at `OrderCreate` and a ±2 % drift check at `OrderConfirm`** is the only invariant the engine must hold.

The working `routes/fena.rs` GBP path is the empirical heartbeat. **No line in that file is touched.** All new functionality extends `OrderRepo` and adds `/api/v1/fx/rates` + `/api/v1/orders/preview`.

---

## Phase 1 — Schema (this turn's deliverable)

Two new migrations timestamped above the current max (`1753300000_disable_reorder_and_abandoned_cart_emails.sql`):

```
1753400000_orders_fx_lock.sql          # 6 columns on orders + CHECK constraint + index
1753400001_fx_rates_snapshot.sql       # new table
```

Plus a safety-net extension to `ecom_db::apply_schema_patches()` so a runtime migration-miss is automatically recovered (per existing pattern in AGENTS.md "Schema patches" section).

---

## Phase 2 — Repository layer

### `crates/ecom-db/src/repositories/order_repo.rs`

1. Extend `OrderRow` (line 17-46) with six new fields:
   ```rust
   pub display_currency: String,             // CHAR(3) — GBP|EUR|USD|SEK
   pub display_total: Decimal,               // NUMERIC(10,2)
   pub fx_rate_locked: Decimal,              // NUMERIC(14,6)
   pub fx_rate_locked_at: DateTime<Utc>,
   pub fx_rate_source: String,
   pub fx_rate_lock_expires_at: DateTime<Utc>,
   ```
2. Update every literal `SELECT` column list (lines 60-65, 75-79, 86-89, 96-99, 113-115, 213-215, 247-251, 272-274, 295-301, 331-336, 510-515) to include the new six columns. The patches already exist for `locale` (added in v1.22.x); the same pattern applies here.
3. Extend `CreateOrderInput` (in `create_order_input.rs`) with six new fields carrying the same values. `from_legacy(...)` defaults them to `("GBP", total, 1.0, now(), "ecb_14:15+boe_16:00", now())` so old callers stay green.
4. Extend `create_order_with_items` to bind the six new column values in the `INSERT INTO orders (...) VALUES (...)` statement (line 234-247). All side-effects remain in the same transaction.

### NEW `crates/ecom-db/src/repositories/fx_rates_repo.rs`

Mirrors the existing `repositories/`. Methods:

- `find_today(quote_currency: &str) -> Result<Option<FxRateRow>, sqlx::Error>` — returns the latest GBP→quote rate for today, `None` if no row.
- `upsert(row: &NewFxRateRow) -> Result<(), sqlx::Error>` — UPSERT by (source, base, quote, as_of) UNIQUE.
- `list_today() -> Result<Vec<FxRateRow>, sqlx::Error>` — for the public API.
- `last_fetched() -> Result<Option<DateTime<Utc>>, sqlx::Error>` — health check.

`FxRateRow` is `sqlx::FromRow`. Stores: `source, base_currency, quote_currency, rate, as_of, fetched_at`.

---

## Phase 3 — Hexagonal wiring

`crates/ecom-http/src/ports.rs` — add `FxRatesPort`:

```rust
#[async_trait]
pub trait FxRatesPort: Send + Sync {
    async fn find_today(&self, quote: &str) -> Result<Option<FxRateRow>, CoreError>;
    async fn upsert(&self, row: &NewFxRateRow<'_>) -> Result<(), CoreError>;
    async fn list_today(&self) -> Result<Vec<FxRateRow>, CoreError>;
    async fn last_fetched(&self) -> Result<Option<DateTime<Utc>>, CoreError>;
}
```

`crates/ecom-http/src/adapters.rs` — add `FxRatesAdapter` that delegates to `FxRatesRepo::new(pool.clone())`.

`crates/ecom-http/src/state.rs` — add `fx_rates: Arc<dyn FxRatesPort>` to `AppState`, init via `Arc::new(FxRatesAdapter::new(pool.clone()))` in `build_state`, and add `pub const fn fx_rates_repo(&self) -> &Arc<dyn FxRatesPort> { &self.fx_rates }`.

---

## Phase 4 — Routes

Two new endpoints. They are scoped to FX and live in a new module per existing vertical-slice convention.

### NEW `crates/ecom-http/src/routes/fx.rs`

```rust
pub async fn get_fx_rates(State(state): State<AppState>) -> Result<Json<ApiResponse<FxRatesResponse>>, CoreError> { ... }
pub async fn preview_order(State(state): State<AppState>, Json(req): Json<PreviewOrderRequest>) -> Result<Json<ApiResponse<PreviewOrderResponse>>, CoreError> { ... }
```

DTOs:
- `PreviewOrderRequest { gbp_total: Decimal, chosen_display_currency: String }`
- `PreviewOrderResponse { display_total, fx_rate_locked, fx_rate_locked_at, fx_rate_lock_expires_at, fx_rate_source }`
- `FxRatesResponse { base: "GBP", as_of, source: "ecb_14:15+boe_16:00", rates: HashMap<String,f64>, fetched_at }`

`preview_order` will use `state.fx_rates_repo().find_today(...)` from inside the route handler. NO drift-check at preview time (read-only); drift-check happens only at confirm.

### `crates/ecom-http/src/routes/orders.rs::create_order`

After computing the GBP total (line 311 area, before `CreateOrderInput { ... }`), do:

```rust
let fx = state.fx_rates_repo().find_today(&display_currency).await.ok().flatten();
let (display_total, fx_rate_locked, fx_rate_locked_at, fx_rate_lock_expires_at, fx_rate_source) =
    match (display_currency.as_str(), fx) {
        ("GBP", _)                 => (total, Decimal::ONE, now, now + Duration::minutes(30), "ecb_14:15+boe_16:00".to_string()),
        (cur, Some(snapshot))     => (total * snapshot.rate, snapshot.rate, snapshot.fetched_at, now + Duration::minutes(30), "ecb_14:15+boe_16:00".to_string()),
        _                         => return Err(CoreError::Validation("no FX rate for chosen currency today".into())),
    };
```

Then bind into `CreateOrderInput`. This is the FX LOCK — once written, the rate is held for 30 min.

### `crates/ecom-http/src/routes/mod.rs`

Append `mod fx;` and register the new endpoints:

```rust
.route("/fx/rates", get(fx::get_fx_rates))
.route("/orders/preview", post(fx::preview_order))
```

### DRIFT CHECK (where)

The drift check at `OrderConfirm` lives in **`crates/ecom-http/src/services/payment_pipeline.rs::confirm_payment`** (line 27 area). Try to mutate before invoking `confirm_payment`:

```rust
let order = state.order_repo().find_by_id(order_id).await?;
let live  = state.fx_rates_repo().find_today(&order.display_currency).await.ok().flatten();
if let (Some(ord), Some(snap)) = (order.as_ref(), live) {
    if exceeds_tolerance(ord.fx_rate_locked, snap.rate) {
        return Err(CoreError::Conflict("FX rate drifted beyond ±2% tolerance. Please re-confirm order.".into()));
    }
}
```

This is invoked from `fena::verify_payment` (which we **DO NOT TOUCH**), `gocardless::webhook`, `stripe::webhook`, `wallid::webhook`, and the `payment_poller` after crypto confirmation. The check sits BELOW all of those entrypoints, so GBP orders trivially pass (rate = 1.0, tolerance = 0).

---

## Phase 5 — Worker

`crates/ecom-worker/src/fx_rate_refresh.rs` — flat file (matches existing `payment_poller.rs`, `subscription_worker.rs`, etc., NOT `jobs/mod.rs`):

```rust
pub struct FxRateRefreshConfig { pub ecb_interval_secs: u64, pub boe_interval_secs: u64 }
impl Default for FxRateRefreshConfig { ... }
pub async fn run(state: AppState, cfg: FxRateRefreshConfig) -> anyhow::Result<()> { ... }
```

Initial implementation: try ECB SDMX REST API for EUR/USD/SEK vs EUR refs; then pivot through GBP/EUR (BoE daily). UPSERT into `fx_rates_snapshot`. On full failure, fall back to last-good snapshot with `source = 'fallback_static'`.

The brand binary spawns this alongside `payment_poller` (interval 14:30 UTC + 16:30 UTC cron, or simpler 4-hour if cron is overkill).

---

## Phase 6 — Tests + cargo pipeline

`cargo nextest run --workspace --lib --locked` (uses nextest per AGENTS.md). New unit tests:

- `order_repo.rs` — extend `#[cfg(test)]` mod to assert OrderRow serializes/deserializes with FX fields; extend fixtures so tests don't break.
- `fx_rates_repo.rs` — round-trip UPSERT/SELECT; UNIQUE constraint assertion.
- `payment_pipeline.rs` — drift-check branch: GBP order always passes; EUR order above-tolerance rate returns `409 Conflict`.

---

## Phase 7 — Strict-check pipeline (the user's literal ask)

```
cargo fmt --check --all
cargo clippy -p ecom-server -- -D warnings
cargo test -p ecom-server --lib --locked
cargo sqlx prepare -- --lib
```

`--locked` per AGENTS.md CI convention. `ecom-server` is the brand binary name; the v7 changes sit in `ecom-db` and `ecom-http` but the workspace orchestrates the build through `binary/src/main.rs`.

---

## Out-of-scope (per AGENTS.md override log)

- `routes/fena.rs` — DO NOT TOUCH. Working GBP production path; empirically correct.
- `Cargo.toml` workspace-level dependencies — no new crates needed (reqwest, serde, chrono, rust_decimal, sqlx already present).
- `ecom-wallet` WASM build — preserve.
- Bump `Cargo.toml` git-dependency tag from `v1.22.39` to the new tag — this is the consumer's job after PR merge.

---

## Risk register (top 6)

1. **Migration 1753400000 may not apply on a partial-failure deploy** — go through `ecom_db::run_migrations()`. Failure will surface in `_sqlx_migrations`. Use the schema-patch safety net as designed.
2. **`cargo sqlx prepare` MUST regenerate `.sqlx/` cache** after the migration + the updated SELECTs in `order_repo.rs`. CI sets `SQLX_OFFLINE=true`; stale cache = compile error.
3. **Drift check at non-GBP confirm path** — must return 409 BEFORE invoicing (`invoice_number_for` + `mark_invoice_sent` would otherwise be invoked). The check belongs in `payment_pipeline::confirm_payment` which is called before invoice generation.
4. **Existing tests will break** if `OrderRow` gains fields without test fixtures. Plan to extend `apply_schema_patches` with the 6 new columns as IF NOT EXISTS, so test DBs don't fall apart on partial bootstrap.
5. **Worker file path** is `crates/ecom-worker/src/fx_rate_refresh.rs` (literal flat), NOT `crates/ecom-worker/src/jobs/fx_rate_refresh.rs` discovered in the v1.22.x worker docs.
6. **Two `unwrap()` instances already tracked as debt** — copy/extend without adding new ones. `-D warnings` clippy rule will catch it.

---

## Sign-off checklist (per-phase completion gate)

- [ ] Phase 1: Both migrations written; `apply_schema_patches` extended.
- [ ] Phase 2: `OrderRow` + `CreateOrderInput` extended; `FxRatesRepo` created.
- [ ] Phase 3: `FxRatesPort` + `FxRatesAdapter` + `AppState` wiring.
- [ ] Phase 4: `routes/fx.rs` + `/orders/preview` + drift check at `confirm_payment` + route registration.
- [ ] Phase 5: `fx_rate_refresh` worker.
- [ ] Phase 6: unit tests for migration + repo + drift path.
- [ ] Phase 7: `cargo fmt` + `cargo clippy` + `cargo test --lib --locked` + `cargo sqlx prepare` all green.

---

## See also

- `/home/joshua/Dev/kp_ecom/docs/FENA_MULTI_CURRENCY_REPORT.md` — v7 plan (consensus reality).
- `/home/joshua/Dev/kp_ecom/docs/FENA_MULTI_CURRENCY_ENGINE_PR.md` — crystal-ball this plan executes.
- `/home/joshua/Dev/kp_ecom/docs/FENA_MULTI_CURRENCY_EXECUTED.md` — kp_ecom Phase 5 surface log.
- `/home/joshua/Dev/ecom-engine/AGENTS.md` §Agent override log — permission boundary for this work.
