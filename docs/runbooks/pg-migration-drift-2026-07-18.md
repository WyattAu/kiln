# PG migration drift runbook — 2026-07-18

This runbook resolves the `column "verified_purchase" does not exist` and
`column "position"` (from `seo_internal_links`) errors observed in Supabase
Postgres on 2026-07-18. They are the symptom of two drift migrations that may
not have been applied:

| Migration | Adds / changes | Symptom if missing |
|---|---|---|
| `1700000021_enhance_reviews.sql` | `product_reviews.{verified_purchase, helpful_count, images, response}` + 3 indexes | `42703 column "verified_purchase" does not exist` on every review_repo.rs query |
| `1750000010_seo_infrastructure.sql` | `seo_internal_links` table with `position text NOT NULL` + 1 unique index + 1 source index | `42703 column "position" does not exist` on every seo_internal_link_repo.rs query |

Note: the `position` errors specifically observed on 2026-07-18 were from
**`product_repo.rs:list_variants_by_product_ids`** (`ORDER BY product_id, position`),
which is fixed in PR 1 of this commit series rather than via the seo
migration. **Both** the engine-code fix and the runbook fix below are needed:
the migration protects `seo_internal_link_repo.rs`; the code fix protects
`product_repo.rs`.

## Step 1 — Audit on production

```bash
# 1a. Confirm files are still tracked in git
git -C /home/joshua/Dev/ecom-engine log --oneline \
  -- crates/ecom-db/migrations/1700000021_enhance_reviews.sql
git -C /home/joshua/Dev/ecom-engine log --oneline \
  -- crates/ecom-db/migrations/1750000010_seo_infrastructure.sql
# Both must return at least one SHA. If empty: see Step 4.

# 1b. Query _sqlx_migrations against the production DATABASE_URL
psql "$DATABASE_URL" -c "
  SELECT version, description, success, execution_time
  FROM _sqlx_migrations
  WHERE version IN ('1700000021', '1750000010')
  ORDER BY version;
"
```

## Step 2 — Decision tree

| Audit result | Action |
|---|---|
| Both rows present, `success = true` | Stop. The errors are not from missing migrations; investigate where the queries are actually executing (could be a separate dev/test DB, or a stale read replica). |
| Both rows absent, files still in git | Proceed with Step 3 against staging then prod. |
| One row absent, the other present | Apply only the absent one. The present one was already applied successfully. |
| Files missing from git | Proceed with Step 4 (backfill recreation). |

## Step 3 — Apply via `sqlx migrate run`

```bash
# 3a. Pre-apply sanity check (run against STAGING first).
# Catches an existing duplicate in mv_top_products that would block the
# `CREATE UNIQUE INDEX idx_mv_top_products_unique` in 1700000081. The MV source
# `GROUP BY (product_name, variant_name)` should produce zero duplicates, but
# past data fixes could have left stragglers. If this query returns rows, stop
# and triage the dupes before applying the migration.
psql "$STAGING_DATABASE_URL" -c "
  SELECT product_name, variant_name, COUNT(*)
  FROM public.mv_top_products
  GROUP BY 1, 2
  HAVING COUNT(*) > 1;
"
# Expect: 0 rows.

# 3b. Apply to staging first
sqlx migrate run \
  --source crates/ecom-db/migrations \
  --database-url "$STAGING_DATABASE_URL"

# 3c. Validate on staging
psql "$STAGING_DATABASE_URL" -c "\d product_reviews"
#    Expect: includes `verified_purchase boolean`, `helpful_count integer`,
#            `images jsonb`, `response text`.
psql "$STAGING_DATABASE_URL" -c "\d seo_internal_links"
#    Expect: includes `position text NOT NULL DEFAULT 'inline'`.
psql "$STAGING_DATABASE_URL" -c "
  SELECT is_approved FROM product_reviews
  WHERE verified_purchase = true
  LIMIT 1;
"   # Expect: no error.

# 3d. Pre-prod sanity check (run against PROD).
# Same checks as Step 3a, but against $DATABASE_URL. Must be 0 rows. If not,
# stop and triage in #data-ops before applying.
psql "$DATABASE_URL" -c "
  SELECT product_name, variant_name, COUNT(*)
  FROM public.mv_top_products
  GROUP BY 1, 2
  HAVING COUNT(*) > 1;
"

# 3e. Apply to production (15:00 UTC outside peak traffic).
sqlx migrate run \
  --source crates/ecom-db/migrations \
  --database-url "$DATABASE_URL"
```

These migrations are safe to apply live: `1700000021` uses `ADD COLUMN IF NOT EXISTS`
additive (no destructive change) and `1750000010` creates a new table (no rows
exist yet). Expected total downtime per migration: **0 ms.**

## Step 4 — Backfill (if files lost from git)

This is the path to take when `1750000010_seo_infrastructure.sql` (or
`1700000021`) is no longer in `git log`. **Do NOT** push the original file
content under a re-issued migration number; instead, write a fresh migration
that uses `IF NOT EXISTS` guards and references the would-be upstream. The
precedent for this pattern is
`1700000035_search_vector_other_names_and_hidden_names.sql`, which filled in
for `1700000020_add_full_text_search.sql` when it was missing from a freshly
seeded DB.

```sql
-- 1700000082_backfill_reviews_verified_purchase.sql
-- (only if 1700000021_enhance_reviews.sql is no longer in git)
ALTER TABLE product_reviews
    ADD COLUMN IF NOT EXISTS verified_purchase BOOLEAN DEFAULT false;
ALTER TABLE product_reviews
    ADD COLUMN IF NOT EXISTS helpful_count     INTEGER DEFAULT 0;
ALTER TABLE product_reviews
    ADD COLUMN IF NOT EXISTS images            JSONB    DEFAULT '[]'::jsonb;
ALTER TABLE product_reviews
    ADD COLUMN IF NOT EXISTS response          TEXT;

CREATE INDEX IF NOT EXISTS idx_reviews_product_created
    ON product_reviews(product_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_reviews_pending
    ON product_reviews(is_approved, created_at DESC) WHERE is_approved = false;
CREATE INDEX IF NOT EXISTS idx_reviews_verified
    ON product_reviews(product_id, verified_purchase) WHERE verified_purchase = true;

-- Reference: 1700000021_enhance_reviews.sql is gone from git; this migration
-- recreates its effects under a fresh slot to keep `_sqlx_migrations` history
-- honest about what was applied and when.
```

A counterpart `1700000083_backfill_seo_internal_links.sql` follows the same
template for `1750000010`. The full template is below so the operator is not
dependent on retrieving the lost upstream file:

```sql
-- 1700000083_backfill_seo_internal_links.sql
-- (only if 1750000010_seo_internal_links.sql is no longer in git)
CREATE TABLE IF NOT EXISTS public.seo_internal_links (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    source_type   text NOT NULL,
    source_slug   text NOT NULL,
    target_type   text NOT NULL,
    target_slug   text NOT NULL,
    anchor_text   text NOT NULL,
    position      text NOT NULL DEFAULT 'inline',
        -- "inline" | "sidebar" | "footer" | "related"
    is_active     boolean NOT NULL DEFAULT true,
    created_at    timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_seo_internal_links_unique
    ON public.seo_internal_links (source_type, source_slug, target_type, target_slug)
    WHERE is_active = true;

CREATE INDEX IF NOT EXISTS idx_seo_internal_links_source
    ON public.seo_internal_links (source_type, source_slug)
    WHERE is_active = true;

-- Reference: 1750000010_seo_infrastructure.sql is gone from git; this
-- migration recreates its seo_internal_links effects under a fresh slot
-- to keep `_sqlx_migrations` history honest about what was applied and when.
-- NB: companion files 1750000011_seed_seo_internal_links.sql and
-- 1750000012_seed_seo_glossary.sql add rows (not schema) and remain
-- optional — the schema is functional without them.
```

Both must be authored as part of this PR series if Step 1 confirms the
originals are lost — author them then re-run Step 2 + Step 3 with the new
numbers.

## Step 5 — Post-apply validation

```sql
SELECT relname FROM pg_class WHERE relname IN ('product_reviews','seo_internal_links');
SELECT column_name FROM information_schema.columns
WHERE table_name='product_reviews' AND column_name IN ('verified_purchase','helpful_count','images','response');
SELECT column_name FROM information_schema.columns
WHERE table_name='seo_internal_links' AND column_name='position';
-- All three queries must return non-empty result sets.
```

After this runbook completes, the `verified_purchase` and `position`
42703 errors should disappear from Postgres logs. The `make_interval`,
`page_views`, and `REFRESH CONCURRENTLY` errors are resolved by
PR 1 (engine code fixes) and PR 2 (the new `1700000081` migration) of this
commit series — not by this runbook.
