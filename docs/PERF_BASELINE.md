# Performance baseline — optimization program

Harness: `scripts/bench-baseline.sh` (k6 `scripts/load/dinner-rush.js`).
Gate rule: every perf PR re-runs the harness and pastes before/after here.
Test rows use `load-test-*@test.local` emails — sweep after each run
(see script footer for the DELETEs).

## Baseline: 2026-09-07 (pre-optimization, engine v1.62.5)

Setup: local `homebite-server` (release, default pool `max_connections=20`),
Supabase session pooler eu-west-2, k6 `DURATION=1m RPS_TARGET=20`
(70 VUs max: 20 browse + 50 order). Prod DB, test rows swept after
(439 orders created, 0 remaining).

| Scenario | p50 | p95 | Result |
|----------|-----|-----|--------|
| menu browse (`GET /products?per_page=12`) | 231 ms | 10 255 ms | ✗ (threshold p95<250) |
| order placement (`POST /orders`) | 159 ms | 11 129 ms | ✗ (threshold p95<600) |
| order success rate | — | — | ✗ (<0.99 across run) |

Sequential (unloaded) probes, same setup:

| Endpoint | min | med | max |
|----------|-----|-----|-----|
| `GET /products?per_page=12` | 41 ms | 100 ms | 324 ms |
| `GET /health` (single `SELECT 1`) | 85 ms | 98 ms | 192 ms |
| `GET /vendors/nonna-rosa` | 94 ms | 111 ms | 140 ms |

Reading: single-request latency ≈ 100 ms, dominated by pooler RTT
(`SELECT 1` alone costs ~90 ms median). Under 70-VU concurrency the p95
collapses to ~10 s — classic pool-exhaustion queueing (20 connections,
15 s acquire timeout) against a remote pooler. This is exactly what
Phases 1–3 target: pool visibility + pressure signal (done: `pool_stats`
size/idle/active/utilization, readiness `Degraded` past 85%), then
singleflight, per-route bulkheads, PgListener push, and pool tuning.

## History

- 2026-09-07: baseline above (engine v1.62.5, `ebb0224`). k6 script fixed
  in same commit: variant IDs (was sending product IDs → all orders
  rejected), `maxVUs` floor (broke `RPS_TARGET<50` runs).
- 2026-09-07 (pool tuning recon, kp prod env): the real ceiling is the
  **Supabase session pooler, not the app**. Session mode (`:5432`) is
  capped at `pool_size: 15` client slots project-wide — observed live as
  `(EMAXCONNSESSION)` when a second instance connected (prod pool 10 +
  realtime LISTEN 1 + bench instance ≈ ceiling). Tx mode (`:6543`) is
  **blocked**: Supavisor does not track/deallocate named prepared
  statements across multiplexed clients in this project's config, and
  sqlx names statements during prepare even with cache capacity 0 →
  `prepared statement "sqlx_s_1" already exists` in after_connect on
  every fresh connection. Unblocking tx mode requires Supavisor
  `max_prepared_statements` enabled server-side (dashboard), or staying
  on session mode with `pool_size` raised there. Shipped enablers:
  `REALTIME_DATABASE_URL` (engine `d70ef214`) so the bridge can keep a
  session connection if/when the pool moves to tx mode, and the kp
  binary pool cap raised 10 → 30 (`min(10)` guard removed). KP prod
  currently runs pool 10; next step after the dashboard change:
  `DB_MAX_CONNECTIONS=30` env, restart, re-run the harness.
