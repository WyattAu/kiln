# Third-Brand Drill — 2026-09-18

**Question:** can a brand-new business boot the engine from the `starter`
template with config-only changes? **Method:** cloned `starter` to a scratch
dir, bumped the engine pin v1.50.0 → v1.86.0, edited only `brand.toml`,
booted against a fresh vanilla `postgres:16-alpine`, and exercised the
public API.

## Verdict

**Boots and serves — with two serious findings the drill caught** (F1, F2).
The composition-root API (`AppState` builders, `Config`, migration calls)
did not change at all across v1.50 → v1.86: the starter's 323-line
`main.rs` needed zero edits.

## Findings

| # | Severity | Finding | Disposition |
|---|---|---|---|
| F1 | **Blocker** | Fresh vanilla-Postgres deploys abort the migration chain at `1700000048` (needs `pgvector`); sqlx stops there, so **every later migration is silently skipped** (`compare_at_price` etc.) and product routes 500. CI's fresh-chain job never caught it because the CI Postgres ships pgvector. | **Fixed** in `ecom_db::run_migrations`: extension pre-flight (`pgcrypto`, `pg_trgm`, `vector`) + ERROR-level diagnostic with applied-count when the chain aborts on a missing extension. Starter now ships a pgvector compose file. |
| F2 | High (doctrine) | The engine's migration chain seeds **Kingston Peptides' real catalog** (`1700000014_seed_products.sql`, `1700000015`, `1700000033_seed_blog_posts.sql`, `1700000034`), violating the tenancy doctrine ("brand names never appear in engine code"). Every fresh brand inherits KP's products/blog/batches. | **Open — do NOT simply delete.** KP's production rows ARE these seed rows; a delete-by-UUID migration would wipe KP's catalog when KP bumps its pin. Proper fix (future): brand-local seed chain (brand repos own `migrations/`), engine seeds deprecated + emptied for brands that opt in. Requires the brand-migration mechanism to exist first. |
| F3 | Medium | `starter` pinned v1.50.0 (~8 months behind). | **Fixed** — starter bumped to v1.86.0. |
| F4 | Medium | Starter README claimed a "pre-seeded burger menu" (the seed is actually the KP catalog, see F2) and never mentioned the pgvector requirement. | **Fixed** — starter README corrected, `docker-compose.yml` added (`pgvector/pgvector:pg16`). |
| F5 | Low | `brand.toml` is embedded at compile time (`include_str!`); running a prebuilt binary from a cwd without `./brand.toml` silently uses the **bake-time** identity. The WARN exists but is easy to miss — identity edits appear to do nothing. | Documented in starter README (run the binary with `brand.toml` as cwd, or rebuild). Candidate future fix: log loaded brand name+source at INFO. |

## What worked first-try

- `cargo build` against v1.86.0 — zero API drift in the starter.
- Fresh-DB boot: migrations (as far as the chain reaches), admin
  bootstrap, workers, realtime bridge, rate limiter fallback, health,
  OpenAPI, `/tenant/config`.
- Brand identity flows end-to-end from `brand.toml` (name, domain,
  tagline, feature gates, neutral `ORD` order prefix).

## Re-running the drill

```bash
cp -r starter /tmp/drill-brand && cd /tmp/drill-brand && rm -rf target
# edit brand.toml, then:
docker run -d --name drill-pg -e POSTGRES_PASSWORD=drill -e POSTGRES_USER=drill \
  -e POSTGRES_DB=drill -p 127.0.0.1:5599:5432 pgvector/pgvector:pg16
DATABASE_URL="postgres://drill:drill@127.0.0.1:5599/drill" \
JWT_SECRET="<32+ chars>" ./target/debug/store-server
# expect: migrations applied IN FULL, then:
curl localhost:4000/api/v1/tenant/config   # your brand identity
```
