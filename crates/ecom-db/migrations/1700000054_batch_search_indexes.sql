-- Phase 0.3a: search backend indexes for the batches table.
--
-- pg_trgm MUST be installed before this migration runs.
-- Verify with: SELECT extname FROM pg_extension WHERE extname='pg_trgm';
-- Install if missing: CREATE EXTENSION IF NOT EXISTS pg_trgm;
-- (run by the deploy script, not this migration -- see C1 fix in
-- ADMIN_BATCHES_GAP_PLAN.md \u00a710.3.2; pg_trgm requires superuser
-- privileges and should not be in an application-level migration.)

-- 1. GIN trgm on batch_number: turns `ILIKE '%abc%'` substring
--    filter into an index scan instead of a sequential scan.
-- 2. Composite btree on (product_variant_id, status) WHERE
--    deleted_at IS NULL: index-only for the most common drilldown
--    (operator filters by variant + status on the active set).
-- 3. Partial btree on status WHERE deleted_at IS NULL: the
--    default admin listing never pays soft-delete scan cost.
--
-- All idempotent (CREATE INDEX IF NOT EXISTS), so the migration
-- is safe to re-apply.

CREATE INDEX IF NOT EXISTS idx_batches_batch_number_trgm
    ON batches USING gin (batch_number gin_trgm_ops);

CREATE INDEX IF NOT EXISTS idx_batches_variant_status_active_btree
    ON batches(product_variant_id, status)
    WHERE deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_batches_status_active
    ON batches(status)
    WHERE deleted_at IS NULL;
