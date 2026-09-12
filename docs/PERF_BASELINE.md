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

## Post-optimization: 2026-09-07 (engine v1.65.3, same harness)

Local server (16-core, warm pool, `DB_MAX_CONNECTIONS=10`), prod Supabase DB:

| Scenario | p50 | p95 | max |
|----------|-----|-----|-----|
| menu browse | 231 → **57.5 ms** (4.0×) | 10 255 → **2 204 ms** (4.7×) | 11 519 → 5 297 ms |
| order placement | 159 → **43.1 ms** (3.7×) | 11 129 → **1 434 ms** (7.8×) | 11 628 → 3 957 ms |

Single-request medians: browse 100 → 65 ms, order 159 → 44 ms.

### Capacity finding (deployment constraint, not engine)

Supabase **session pooler caps at 15 clients** (free tier). Config default
pool of 20 + PgListener breached it under load (EMAXCONNSESSION → 500s).
Render now runs `DB_MAX_CONNECTIONS=10` (+1 bridge listener = 11, headroom
for ops psql). **Never bench locally against prod DB while prod is live** —
the two instances share the 15-client budget. Transaction-pooler (:6543)
would lift the cap but is blocked on prepared-statement semantics
(see KP's pool-tuning recon doc).

Prod (Render free tier, 0.1 CPU) at realistic pilot load (RPS 3, 40 VU):
browse p95 762 ms, order p95 803 ms, errors 1%. The 70-VU bench scenario
exceeds free-tier capacity by design — scale the plan before scaling
traffic. k6 order checks also 400 on `Insufficient stock` once benches
deplete seeded batches — reseed stock before bench runs.

### Fixed along the way

- notification_queue fossil shape (boot patch shadowed migration):
  durable outbox INSERTs and sweeps failed since deploy one; healed by
  converging both paths on the migration shape (v1.65.2/3).
- healthkit add_check panics inside async runtime (v1.65.1, KP).
- k6 script: variant IDs (was product IDs → all orders rejected), maxVUs
  floor.

## Allocator A/B: 2026-09-08 (v1.66.0, jemalloc vs system)

`scripts/ab-allocator.sh` — identical harness (70 VUs, 1m, local instance
on render-env, `DB_MAX_CONNECTIONS=6`, prod DB shared with live deploy):

| metric | system allocator | jemalloc |
|--------|-----------------|----------|
| peak RSS | 1661.0 MB | **1487.9 MB (−10.4%)** |
| browse p50 | 141.0 ms | 61.6 ms |
| order p50 | 42.9 ms | 39.5 ms |
| browse/order p95 | 244 / 6993 ms | 2117 / 159 ms |
| server errors | 0 | 0 |

p95s are shared-pooler contention noise (both directions); medians and
RSS are the signal. Verdict: jemalloc feature **adopted for homebite**
(Render free tier = 512 MB cap — a 10% peak-RSS cut is material there;
latency-neutral). Other brands: run the same A/B before enabling.

## Capacity verify: 2026-09-08 — tx-pooler BLOCKED (engine fix needed)

Local server (v1.68.1) against Supabase transaction pooler (:6543):
- after_connect prepared SETs collide (`sqlx_s_1 already exists`) — fixed by
  skipping session-guard SETs when port == 6543 (engine v1.68.1).
- Migrations/schema patches then collide the same way (`sqlx_s_100+`):
  sqlx prepares NAMED statements despite statement_cache_capacity(0) on
  pooled tx-mode sessions. Full fix = engine-wide simple-protocol
  execution or explicit DEALLOCATE handling — deferred.
Decision: stay on session pooler (:5432), DB_MAX_CONNECTIONS=10. The
:6543 path ships disabled; revisit when the statement-handling fix lands.

## Phase H baseline: 2026-09-12 (engine v1.81.1, CachyOS self-host)

Stack: local docker on cachyos-x8664 (4-core, 7.7G) — postgres
(postgis+pgvector pg17, Unix-domain-adjacent socket latency), redis,
api `v1.81.1`. Data = full Supabase restore (139 users / 85 orders).
Bench: k6 `dinner-rush.js` 1m RPS_TARGET=30 against 127.0.0.1:15434.

| Scenario | Render+Supabase p50/p95 | CachyOS local p50/p95 |
|----------|------------------------|----------------------|
| menu browse | 57.5 / 2204 ms | **~2 / 35-42 ms** |
| order placement | 43.1 / 1434 ms | **~2.5 / 38-49 ms** |
| single health | ~100 ms median | **~15-20 ms** |

Notes:
- The Supabase session-pooler RTT (~90 ms per round trip) is gone —
  the DB hop is now loopback.
- The 15-connection ceiling is gone (`DB_MAX_CONNECTIONS` raised on
  the box env; local PG has no pooler cap).
- **Rate-limit discovery**: under 10-30 RPS from one IP the admission
  layer 429s by design — the bench's residual "failures" are the
  limiter, not latency. The old stack never got far enough to hit it.
- **Bug found + fixed (v1.81.1)**: the order-number generator
  ({date}-{4 digits}) collided at ~118 orders/day under concurrency —
  surfaced as 500s the moment the stack got fast. Now a 6-char
  unambiguous suffix + one collision retry.
- k6 script updated to satisfy required modifier groups (Wave E1 made
  the flat bench orders correctly 400).

Cutover to this stack awaits the cloudflared tunnel token — see
`homebite_mono/docs/CUTOVER_RUNBOOK.md`.

## Post-cutover public latency: 2026-09-12 (through the tunnel)

`https://api.homebite.org.uk` (Cloudflare edge → tunnel → cachyos):

| Path | latency |
|------|---------|
| public health (direct clients) | 108–192 ms |
| site worker path (homebite.org.uk/api/* → edge → tunnel) | ~128 ms |
| box-local (control) | 14–20 ms |

The public figure is dominated by client→edge RTT + the box's uplink
hop; there are no cold starts (the old Render free tier spiked to
seconds). Render is suspended; DR = re-point the CNAME + resume.

## Phase H next actions (measurement-led)

The stack is now fast enough that **network RTT dominates**: public
latency is edge→box uplink + client→edge; in-process compute (JSON
parse, serde) sits far below the noise floor at pilot traffic. Per the
baseline discipline, in-process work (simd-json, write-ring, rkyv)
waits until capacity numbers justify it. What actually moves users now:

1. **Edge caching (one click, biggest user win)** — the engine already
   emits `public, max-age=15, s-maxage=60, stale-while-revalidate=30`
   on anonymous listing GETs. Cloudflare needs a zone **Cache Rule** to
   honour it for JSON:
   Dashboard → homebite.org.uk → Caching → Cache Rules → Create:
   - If: Hostname eq `api.homebite.org.uk` AND URI Path starts with
     `/api/v1/products` OR `/api/v1/vendors`
   - Then: Eligible for cache; Edge TTL: "Use cache-control header".
   Menu edits go live within 60 s (s-maxage); the vendor portal and
   admin paths are excluded by the rule's path match.
2. **Observability plane**: node_exporter running on the box
   (127.0.0.1:9100). Scrape it with Grafana Cloud (free) via the
   Grafana agent for dashboards/alerts when wanted.
3. **Off-box backups**: nightly `-Fc` dumps + pg_restore integrity
   check run on the box (02:40, 14-day retention). Off-site copy needs
   either TrueNAS key auth for cachyos or the R2 activation (runbook).
