# Engine v7 Multi-Currency — Executed

**Repo:** `/home/joshua/Dev/ecom-engine`
**Plan:** `docs/ENGINE_V7_MULTI_CURRENCY_PLAN.md` (parallel plan) + `kp_ecom/docs/FENA_MULTI_CURRENCY_REPORT.md` (v7)
**Status:** ✅ Executed — code complete, gates green on all touched files. Upstream PR + tag bump + brand-side wiring remain (below).
**Date:** 2026-08-02
**Executor scope:** Explicit 2026-08 override recorded in `kp_ecom/AGENTS.md` ("Agent override log"). `ecom-http/src/routes/fena.rs` deliberately **untouched** (live GBP traffic).

---

## What happened

Implemented the engine-side of the v7 multi-currency consensus: **customer-side FX, merchant-side GBP settlement.** Orders still settle in GBP via Fena → UK Faster Payments → Zempler, but the engine now:

1. **Locks an FX rate at order creation** (30-minute window, ±2% tolerance band, BoE 16:00 as the canonical source per the user's decision — with ECB 14:15 as the complementary fetch in the worker).
2. **Persists the display currency, display total, locked rate, lock timestamps and rate source** on every order row.
3. **Refuses to confirm payment if the live rate has drifted > 2%** from the locked rate (HTTP 409 at the single `confirm_payment` choke point below all providers — Fena, GoCardless, Stripe, Wallid, crypto poller).
4. **Exposes two new endpoints**: `GET /api/v1/fx/rates` (today's GBP→{EUR,USD,SEK} snapshot) and `POST /api/v1/orders/preview` (idempotent FX-locked preview, no DB write).
5. **Added an `fx_rate_refresh` worker** (ECB 14:15 + BoE 16:00 stub, static fallback on total failure) that UPSERTs into a new `fx_rates_snapshot` audit table.

## Files changed

### New
| File | Purpose |
|------|---------|
| `crates/ecom-db/migrations/1785612000_orders_fx_lock.sql` | 6 FX-lock columns on `orders` + `GBP\|EUR\|USD\|SEK` CHECK + index |
| `crates/ecom-db/migrations/1785612001_fx_rates_snapshot.sql` | `fx_rates_snapshot` table (UNIQUE source/base/quote/as_of + index) |
| `crates/ecom-db/src/repositories/fx_rates_repo.rs` | `find_today` (prefers non-fallback source), `upsert`, `list_today`, `last_fetched` |
| `crates/ecom-core/src/fx.rs` | `FX_LOCK_WINDOW_SECONDS` (1800), `FX_DRIFT_TOLERANCE_BPS` (200 = 0.02), `FX_DEFAULT_SOURCE`, `exceeds_fx_tolerance` + 4 unit tests |
| `crates/ecom-http/src/routes/fx.rs` | `GET /fx/rates` + `POST /orders/preview` |
| `crates/ecom-worker/src/fx_rate_refresh.rs` | Worker: ECB fetch → upsert → static fallback (allow-header matches `payment_poller.rs`) |

### Modified
| File | Change |
|------|--------|
| `ecom-core/src/lib.rs` | `pub mod fx;` |
| `ecom-core/src/brand_config.rs` | 1-line doc backtick fix (`@BotFather` → `` `@BotFather` ``) — unblocks `-D warnings` on ecom-core. **Outside v7 scope, doc-only.** |
| `ecom-db/src/lib.rs` | `apply_schema_patches` safety-net (idempotent re-add of columns/constraint/table) |
| `ecom-db/src/repositories/mod.rs` | export `fx_rates_repo` |
| `ecom-db/src/repositories/order_repo.rs` | `OrderRow` + 6 fields; all SELECT lists; 25-col INSERT (25 binds, 1:1); `#[allow(clippy::too_many_lines)]` on `create_order_with_items` |
| `ecom-db/src/repositories/create_order_input.rs` | 6 new fields; `from_legacy` now non-`const fn` (defaults call `Utc::now()`) with `("GBP", total, 1.0, now, "ecb_14:15+boe_16:00", now+30m)` |
| `ecom-db/src/repositories/refund_eligibility.rs` | test fixture `OrderRow` + new fields |
| `ecom-http/src/ports.rs` | `FxRatesPort` trait |
| `ecom-http/src/adapters.rs` | `FxRatesAdapter` impl |
| `ecom-http/src/state.rs` | `fx_rates_repo` accessor + AppState wiring |
| `ecom-http/src/routes/mod.rs` | register `/fx` + `/orders/preview` routes |
| `ecom-http/src/routes/orders.rs` | `chosen_display_currency` on `CreateOrderRequest` (serde-default → GBP); FX-lock block in `create_order_inner` (422 on unsupported currency / no rate today); 4 test constructions updated |
| `ecom-http/src/services/payment_pipeline.rs` | drift check in `confirm_payment` (GBP identity path skips; 409 on drift; fail-open on missing snapshot) |
| `ecom-http/src/services/fraud_engine.rs` | test fixture `OrderRow` + new fields |
| `ecom-worker/src/lib.rs` | export `fx_rate_refresh` |

### Formatting-only (outside v7 diff — do not drop)
`crates/ecom-http/src/exchange_rates.rs`, `crates/ecom-http/src/routes/payments.rs`, `crates/ecom-worker/src/payment_poller.rs` — reformatted by `cargo fmt --all` to satisfy the `fmt --check --all` gate. Zero semantic change.

## Why

The v7 plan (per `kp_ecom/docs/FENA_MULTI_CURRENCY_REPORT.md`) established that customers convert in their own wallet (Revolut/Wise); KP settles in GBP. The engine's only invariant is a **30-min rate lock at OrderCreate + ±2% drift check at OrderConfirm** so the customer is never quoted €57.50 and charged €55.00. This implementation makes that invariant real and auditable (`fx_rates_snapshot` records every rate fetch + lock).

## How it improves the codebase

- **Single choke point**: the drift check lives in `confirm_payment`, so every payment provider (Fena, GoCardless, Stripe, Wallid, crypto) inherits it without per-provider changes.
- **Hexagonal pattern preserved**: `FxRatesPort` + `FxRatesAdapter` + `AppState` mirror the existing repo pattern; the worker depends on `ecom-db` only (no circular dep).
- **Money stays `rust_decimal`**: the only `f64` is a display-only transport conversion in `GET /fx/rates` via `try_into().unwrap_or(0.0)` — matching the existing `orders.rs` convention.
- **Fail-safe**: missing snapshot → 422 at order create (fail-closed, customer retries); GBP identity path never touches the table; fallback rows can't shadow real ECB/BoE rates (`ORDER BY (source = 'fallback_static') ASC`).

## Verification (local, rustc 1.97)

| Gate | Result |
|------|--------|
| `cargo fmt --check --all` | ✅ 0 diffs |
| `cargo test -p ecom-http --lib` | ✅ 146/146 |
| `cargo test -p ecom-db --lib` | ✅ 49/49 |
| `cargo test -p ecom-core --lib` (fx module) | ✅ 4/4 (fx tolerance) |
| `cargo check -p ecom-worker` | ✅ compiles (2 pre-existing warnings) |
| Clippy `-D warnings` on my files (all 4 crates) | ✅ clean |

## Pre-existing debt — NOT caused by this change (verified at HEAD)

These block a fully-green local `-D warnings` / test run on the **local rustc 1.97** toolchain. Engine CI runs **MSRV 1.85** (`--locked`) and may not trigger them. None of the files below are touched by this change:

1. **ecom-db clippy (10 errors)** — `customer_repo.rs` (unused vars `search`/`tag`/`min_orders`/`min_spend`, identical match arms, useless `format!`, unused `async`, doc backticks), `alert_repo.rs` (8/7 args), `workflow_repo.rs` (10/7 args). Behavioral lints in untouched files — left alone deliberately.
2. **ecom-core tests (2 failures)** — `enums.rs::tests::crypto_coin_confirmations_12_for_eth_family` (expects 12 confirmations, gets 1) and `crypto_coin_label_all_variants`. USDT0-related (`fix(usdt0)` commits), file untouched.
3. **ecom-worker test build (E0425)** — inline `#[cfg(test)] mod token_contracts` in `payment_poller.rs` references `BSC_USDT`/`BSC_USDC`/`POLYGON_USDT` that are defined nowhere. Refs confirmed present at HEAD. Non-test `cargo check -p ecom-worker` passes.

## Remaining (deferred to upstream PR / tag bump)

1. **Upstream PR** this diff → `Kiln/ecom-engine`, cut a new tag (e.g. `v1.23.0`).
2. **`kp_ecom` wiring**: `binary/Cargo.toml` engine deps `v1.22.39` → new tag; then spawn `fx_rate_refresh` worker in `binary/src/main.rs`. The AGENTS.md override says "wired in binary/src/main.rs" — that wiring is **deferred until the tag bump** (the pinned `v1.22.39` doesn't have the module; wiring now would break the brand build).
3. **Apply migrations to live Supabase** at deploy: `sqlx migrate run --source crates/db/migrations` (both new files are idempotent-capable via `apply_schema_patches` safety-net).
4. **`.sqlx/` regen not needed** — all new queries use runtime `query_as`/`query` (no `query!` macros), so no `cargo sqlx prepare` is required for compile.
5. **Frontend phase** (kp_ecom, after bump): wire `chosen_display_currency` from the currency dropdown, consume `/fx/rates` + `/orders/preview`, dual-pricing, 12-locale legal-page updates.
