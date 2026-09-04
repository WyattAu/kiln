-- Phase 0.2: soft-delete on `batches` + symmetric FK safety on `batch_variant_stocks`.
--
-- Two changes shipped atomically:
--
-- 1. Add `deleted_at TIMESTAMPTZ NULL` to `batches` so deleted batches are
--    preserved for audit/COA history but excluded from listings and stock math.
--    Partial index on `id WHERE deleted_at IS NULL` keeps the common
--    active-only filter cheap.
--
-- 2. Change `batch_variant_stocks_batch_id_fkey` from `ON DELETE CASCADE` to
--    `ON DELETE NO ACTION`. With soft-delete, the original CASCADE silently
--    dropped variant stock rows when a soft-deleted batch was hard-deleted,
--    leaving orphaned stock entries over time. NO ACTION is symmetric with
--    `order_items.batch_id` (which is already NO ACTION).
--
-- Hard delete is no longer reachable from the application layer. DBAs can
-- still issue raw DELETE only after manually resolving stock rows.

-- Up
ALTER TABLE batches ADD COLUMN IF NOT EXISTS deleted_at TIMESTAMPTZ NULL;
CREATE INDEX IF NOT EXISTS idx_batches_active_id ON batches(id) WHERE deleted_at IS NULL;

ALTER TABLE batch_variant_stocks
  DROP CONSTRAINT batch_variant_stocks_batch_id_fkey;
ALTER TABLE batch_variant_stocks
  ADD CONSTRAINT batch_variant_stocks_batch_id_fkey
  FOREIGN KEY (batch_id) REFERENCES batches(id) ON DELETE NO ACTION;

-- NOTE: sqlx migration files are up-only — the whole file executes in
-- order. A pasted "Down" section here previously self-reversed this
-- migration on fresh databases (dropped deleted_at + the index and
-- restored the CASCADE), which then broke 1700000054's partial indexes
-- and aborted the entire chain. Do NOT re-add a Down block.
