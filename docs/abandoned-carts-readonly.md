# Abandoned Carts — Read-Only Admin Page

## What happened

Added a read-only admin view for abandoned carts. Carts are `orders` rows with `status = 'pending_payment'` older than 24h that have not received a recovery email. The feature introduces:

- `OrderRepo::list_abandoned_carts(cutoff, filters)` in `crates/ecom-db/src/repositories/order_repo.rs` — reuses the `abandoned_cart_worker` WHERE predicate verbatim, adds `ILIKE` search on `email`/`order_number` (bound params), `exclude_test` filter, `LIMIT/OFFSET` pagination and a mirrored `COUNT(*)` query (both strings built from the same `where_clause` to prevent total drift). Extended `AbandonedCartCandidate` with `created_at` so the table can sort by age. Clamp `per_page 1..=100`.
- `OrderPort::list_abandoned_carts(cutoff, filters)` in `crates/ecom-http/src/ports.rs` and delegate in `crates/ecom-http/src/adapters.rs`.
- `GET /api/v1/admin/abandoned-carts` in `crates/ecom-http/src/routes/admin_abandoned_carts.rs` (`RequireAdminOrManager`, `PaginatedResponse`, cutoff = `Utc::now() - Config::abandoned_cart_hours` fixed to config, no query-param) registered in `routes/mod.rs` as `mod admin_abandoned_carts` + `.route("/admin/abandoned-carts", get(...))`.
- SPA `AbandonedCartsPage.tsx` in `apps/web/src/components/admin/` with pagination, debounced search, hide-test toggle, table (Date, Order #, Customer, Items+thumbnails, Value, Locale, Promo badge), empty/error states. Nav entry in `AdminNav.tsx` and lazy route in `admin/index.tsx`.

No migration, no new `order_status` value, no new table. Anonymous pre-checkout baskets remain localStorage-only and out of scope.

## Why

No admin listing existed for abandoned carts — only `find_abandoned_carts(cutoff, limit)` for the worker (up to 50, no pagination/search) and the manual trigger `POST /admin/workers/abandoned-cart/run`. Operators could not inspect pending cart value, customer, or age before or after recovery emails. A read-only page closes that gap without mutating order state.

## How it improves the codebase

- Single source of truth: the admin list reuses the worker's exact 8-guard predicate (discount, wire-report, subscription/Gocardless, most-recent-per-email, no later paid order, 7-day cooldown, email/account opt-outs), so the UI shows what the worker will act on.
- Hexagonal boundary respected: repo → port → adapter → AppState → route, consistent with `admin_orders`/`admin_emails`.
- Bounded, safe queries: search uses bound `ILIKE` (no interpolation), pagination mirrors `OrderRepo::list`, `COUNT` mirrors `SELECT` exactly.
- Minimal surface: one new port method, one new route file, one new SPA page; no schema change, no enum migration.

## Verification

- `SQLX_OFFLINE=true cargo test -p ecom-db -p ecom-http --lib` (offline, runtime SQL like `list()` — no `.sqlx` regen needed)
- `cargo clippy -p ecom-db -p ecom-http -- -D warnings` (added `#[allow(clippy::too_many_lines)]` on the new repo method, matching `create_order_with_items`)
- `cargo fmt --check`, `biome check` + `tsc --noEmit` in `apps/web`
- Manual: `GET /admin/abandoned-carts?search=&page=1&per_page=20&exclude_test=true` with a `pending_payment` order at `now()-25h`.
