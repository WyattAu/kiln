-- Migration: extend products_search_vector_update() to fold JSONB alias arrays
-- (`other_names`, `hidden_names`) into the search_vector at weight D, drop the
-- stale reference to the long-removed `short_description` column, and add
-- trigram GIN indexes so the search_suggest path can match aliases by name.
--
-- Companion plan: .specs/09_search_aliases/PLAN.md (audited 2024).
--
-- Filename slot 1700000035 (not 1700000034): the slot 1700000034 is occupied by
-- `1700000034_fix_migration_checksum.sql` (a one-line `_sqlx_migrations`
-- cleanup). Strict sequential numbering against the on-disk list requires we
-- pick the next free slot.
--
-- NOTE on hot-deployment lock semantics (do not change w/o reading the plan):
--   * `DROP INDEX idx_products_search` + `CREATE INDEX` (non-CONCURRENTLY) inside
--     a transaction briefly takes an ACCESS EXCLUSIVE lock on `products`. With
--     the current ~32 rows this is sub-second; once the table grows past ~50k
--     rows migrate to a CONCURRENTLY strategy (which cannot be transaction-
--     wrapped — would need to split out of a transaction).
--   * `UPDATE products SET name = name` is per-row atomic; if many concurrent
--     writes hit `products` during this migration, those writes serialize
--     briefly on row locks.
--   * `CREATE EXTENSION pg_trgm` requires the migration runner to have CREATE
--     privilege on the current database. Supabase's `postgres` role has this;
--     a future less-privileged migration runner will need pg_trgm pre-installed
--     and this line dropped.
--   * Multi-word aliases (e.g. `"Body Protection Compound"` joined with ' '
--     then re-tokenized via `to_tsvector('english', ...)`) yield separate D-
--     weight tsvector tokens. `plainto_tsquery` users see this as expected; a
--     single-word alias query ranks correctly. Intentional.
--   * The two `CREATE INDEX IF NOT EXISTS` lines for `idx_products_name_trgm`
--     and `idx_products_category_trgm` overlap with what
--     `1700000020_add_full_text_search.sql` declares on disk. They are
--     necessary today because 1700000020 was never applied to live Supabase.
--     They become no-ops via `IF NOT EXISTS` once 1700000020 is retroactively
--     applied.

-- ── 1. Replace the trigger function ─────────────────────────────────────
-- Weights:
--   name         = A
--   description  = B
--   category     = C
--   other_names  = D (flattened text array from JSONB)
--   hidden_names = D (flattened text array from JSONB)
--
-- NULL guards: jsonb_array_elements_text() raises a hard PG error on non-array
-- inputs, so we explicitly skip the call when other_names/hidden_names are NULL,
-- 'null', or any non-array JSON value (defensive — current app code always sends
-- an array or NULL, but the DB contract doesn't enforce that).

CREATE OR REPLACE FUNCTION public.products_search_vector_update() RETURNS trigger AS $$
DECLARE
  combined_vector tsvector := ''::tsvector;
BEGIN
  -- A: name (highest weight)
  combined_vector := combined_vector ||
    setweight(to_tsvector('english', COALESCE(NEW.name, '')), 'A');

  -- B: description
  combined_vector := combined_vector ||
    setweight(to_tsvector('english', COALESCE(NEW.description, '')), 'B');

  -- C: category
  combined_vector := combined_vector ||
    setweight(to_tsvector('english', COALESCE(NEW.category, '')), 'C');

  -- D: other_names — flatten JSONB array of strings into a single text and
  -- tokenize at weight D.
  IF NEW.other_names IS NOT NULL
     AND jsonb_typeof(NEW.other_names) = 'array'
     AND jsonb_array_length(NEW.other_names) > 0
  THEN
    combined_vector := combined_vector ||
      setweight(
        to_tsvector(
          'english',
          array_to_string(
            ARRAY(SELECT jsonb_array_elements_text(NEW.other_names)),
            ' '
          )
        ),
        'D'
      );
  END IF;

  -- D: hidden_names — same pattern as other_names.
  IF NEW.hidden_names IS NOT NULL
     AND jsonb_typeof(NEW.hidden_names) = 'array'
     AND jsonb_array_length(NEW.hidden_names) > 0
  THEN
    combined_vector := combined_vector ||
      setweight(
        to_tsvector(
          'english',
          array_to_string(
            ARRAY(SELECT jsonb_array_elements_text(NEW.hidden_names)),
            ' '
          )
        ),
        'D'
      );
  END IF;

  NEW.search_vector := combined_vector;
  RETURN NEW;
END;
$$ LANGUAGE plpgsql;

-- ── 2. Drop and recreate the trigger on the canonical key columns ────────
-- `short_description` is intentionally absent — it was dropped earlier and
-- the previous trigger definition still referenced it (the latent bug this
-- migration also fixes on the live DB).

DROP TRIGGER IF EXISTS products_search_vector_trigger ON public.products;

CREATE TRIGGER products_search_vector_trigger
  BEFORE INSERT OR UPDATE OF
    name, description, category, other_names, hidden_names
  ON public.products
  FOR EACH ROW EXECUTE FUNCTION public.products_search_vector_update();

-- ── 3. Backfill every existing row ────────────────────────────────────────
-- We re-set `name` to itself so the BEFORE UPDATE trigger fires on every
-- row and rebuilds the search_vector with the new function. (`updated_at`
-- is intentionally NOT in the OF list, so an `updated_at = updated_at`
-- no-op would NOT fire the trigger.)

UPDATE products SET name = name;

-- ── 4. Recreate the canonical GIN index on search_vector ──────────────────
-- Drop + create (rather than IF NOT EXISTS) so a re-run replaces the index.

DROP INDEX IF EXISTS idx_products_search;
CREATE INDEX IF NOT EXISTS idx_products_search ON public.products USING GIN (search_vector);

-- Enable pg_trgm: required for the `gin_trgm_ops` operator class below.
-- 1700000020 also assumes pg_trgm is available. If the pg_trgm extension was
-- never installed on this DB (live Supabase currently has it missing),
-- the trigram GIN indexes will fail to create — `CREATE EXTENSION` first so
-- subsequent sections always succeed.
CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- ── 5. Trigram GIN indexes for the search_suggest path ────────────────────
-- pg_trgm gives us fuzzy matching. We index the JSONB-cast text so the
-- `% $1` operator in search_suggest can match substrings inside the JSON
-- string form (e.g. `'["BPC-157","Body Protection Compound"]'`). This is the
-- "dirty-text" trade-off documented in .specs/09_search_aliases/PLAN.md; if
-- we later want token-clean matching we can introduce a STORED generated
-- column with a clean space-separated alias string.
--
-- `idx_products_category_trgm` and `idx_products_name_trgm` are intentionally
-- not recreated here — both were already created by 1700000020_add_full_text_search.sql.

CREATE INDEX IF NOT EXISTS idx_products_other_names_trgm
  ON public.products USING GIN ((other_names::text) gin_trgm_ops);

CREATE INDEX IF NOT EXISTS idx_products_hidden_names_trgm
  ON public.products USING GIN ((hidden_names::text) gin_trgm_ops);

-- Backfill the two trigram GIN indexes that 1700000020_add_full_text_search.sql
-- originally created. They were never applied to live Supabase (most migrations
-- past 1700000016 are not present in `_sqlx_migrations`), so we recreate them
-- here. With these in place the search_suggest REWRITE OF x|y|z OR-condition
-- has matching GIN support for all four fuzzy-match inputs.
CREATE INDEX IF NOT EXISTS idx_products_name_trgm
  ON public.products USING GIN (name gin_trgm_ops);

CREATE INDEX IF NOT EXISTS idx_products_category_trgm
  ON public.products USING GIN (category gin_trgm_ops);

-- Refresh planner stats: every row was rewritten by the backfill UPDATE and
-- three new indexes exist, so the planner needs fresh ANALYZE output to make
-- good decisions on the rewritten search_vector queries.
ANALYZE public.products;
