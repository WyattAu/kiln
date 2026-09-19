# F2 Design — Brand-Local Seed Chain (de-seeding the engine)

Drill finding F2 (`docs/THIRD_BRAND_DRILL.md`): the engine's migration
chain seeds Kingston Peptides' real catalog into EVERY fresh deployment
(`1700000014_seed_products.sql`, `1700000015`, `1700000033_seed_blog_posts.sql`,
`1700000034`). This violates the tenancy doctrine and makes the starter
boot with someone else's products.

## Why we cannot just delete those migrations

1. **Checksum doctrine** — sqlx records per-file checksums; editing an
   applied migration stalls long-lived databases at that file (the
   `1700000020` incident class).
2. **KP's production rows ARE the seed rows.** A delete-by-UUID migration
   in the ENGINE chain would wipe KP's live catalog the moment KP bumps
   its engine pin. Never touch brand data from the engine chain.
3. **Ordering dependencies** — `1700000034` (batches) mutates rows from
   `1700000014`/`15`; removing middle files breaks the chain for every
   database that already ran them.

## Design: dual-chain runner (brand opt-in, engine unchanged)

### 1. Runner

`ecom_db` gains:

```rust
/// Run a BRAND-LOCAL migration chain from `dir`, recorded in
/// `_brand_migrations` (separate ledger from `_sqlx_migrations`).
pub async fn run_brand_migrations(pool: &PgPool, dir: &str) -> Result<()>;
```

- Same advisory-lock discipline; strict fail-on-error (brand chains are
  SHORT and owned by the brand — no "tolerating" mode, no boot patches).
- The brand binary calls it after `run_migrations` with its own
  `migrations/` directory. The starter ALREADY ships an empty
  `migrations/` dir for exactly this purpose.

### 2. De-seeding is a brand migration

The engine seed files insert FIXED primary keys (deterministic UUIDs).
A brand that does not want the legacy catalog ships one migration:

```sql
-- migrations/0001_remove_engine_demo_seeds.sql
DELETE FROM product_batches     WHERE product_id IN (SELECT id FROM products WHERE <seed-uuid-set>);
DELETE FROM reviews             WHERE product_id IN (SELECT ...);
DELETE FROM products            WHERE id IN (<seed-uuid-set>);
DELETE FROM blog_posts          WHERE id IN (<seed-uuid-set>);
```

Safety rules:
- DELETE by the exact seed UUIDs only (never `DELETE FROM products`).
- FK order: children before parents.
- Idempotent (`WHERE id IN` is naturally so).
- Homebite's production DB also carries these rows (inherited at its
  first boot); homebite adopts the same brand migration at its next
  engine bump — vendor-scoped storefronts already hide them.

### 3. Rollout order

1. Engine: `run_brand_migrations` + tests + fresh-chain-style CI job
   asserting a brand chain converges on a fresh DB.
2. Starter: ships `0001_remove_engine_demo_seeds.sql` + calls the runner.
3. Homebite + KP: adopt the runner call in their binaries (no-op until
   they add migrations), KP ships NO de-seed migration (the seeds ARE
   its data), homebite ships the de-seed when convenient.
4. Engine docs: mark the seed migrations as LEGACY in
   `crates/ecom-db/migrations/` header comments (comment-only change —
   no checksum impact; comments are not hashed by sqlx... verify, and if
   they are, skip this step and document in DOGFOODING_MAP instead).

### 4. What this unlocks

- Starter boots with an EMPTY, honest catalog.
- Future verticals (vending, pharmacy, fashion) get clean starts.
- The engine's chain becomes append-only infrastructure, never content.

## Non-goals

- Extracting the seed DATA into the engine as opt-in fixtures — brands
  own their content; demo-food already demonstrates the seed-pack repo
  pattern (`brand.toml` + `seed.sql`).
