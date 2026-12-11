-- Migration: 1750000061_add_listing_active_sort_index.sql
--
-- Adds a composite index supporting the listing endpoints' ORDER BY
-- `popularity_rank ASC NULLS LAST, name ASC`, which
-- `/api/v1/products` (homepage + catalog), `/api/v1/products/search`,
-- `ProductRepo::list_active`, and the slim list-active summary path
-- all page through today.
--
-- Why this index exists
-- ─────────────────────
-- Without it, Postgres re-sorts the limit-offset window on every page
-- request. With ~10–100 rows the cost is sub-second today, but on a
-- growing catalog the planner starts spilling to disk. The composite
-- btree lets the existing query read directly from an index-ordered
-- scan, with no sort step.
--
-- Why `NULLS LAST` in the index keys
-- ──────────────────────────────────
-- Postgres natively supports `ASC NULLS LAST` (and `DESC NULLS FIRST`)
-- in CREATE INDEX; the supplier Supabase runs PG 15+. The composite
-- key matches the ORDER BY clause 1:1, so the planner picks it
-- without COALESCE-sentinel tricks. NULL ties fall back to `name`
-- deterministically via the trailing key.
--
-- Why NOT `CONCURRENTLY`
-- ──────────────────────
-- sqlx-cli wraps every migration inside a transaction block, and
-- CREATE INDEX IF NOT EXISTS CONCURRENTLY cannot run inside a transaction. The
-- products table holds ~10–100 rows; the brief ACCESS EXCLUSIVE lock
-- during index build is sub-second. Switching to CONCURRENTLY can be
-- revisited at production-scale row counts (the change set would
-- either drop this file's transaction wrapper, or split into two
-- plain-tx + non-tx commands).
--
-- Idempotent (IF NOT EXISTS); matches the style of every other
-- migration in this repo (see 1700000035_search_vector_other_names_and_hidden_names.sql
-- for a longer precedent of the same idiom).
--
-- ANALYZE refreshes planner stats after the index build.

CREATE INDEX IF NOT EXISTS idx_products_active_popularity_asc_nulls_last
  ON products (is_active, popularity_rank ASC NULLS LAST, name);

ANALYZE products;
