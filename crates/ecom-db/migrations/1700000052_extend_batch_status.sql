-- Phase 0.1: extend the BatchStatus enum to include Quarantined and Consumed.
--
-- Engine `BatchStatus` (crates/ecom-core/src/enums.rs) is being extended to
-- five variants: Active, Quarantined, Expired, Recalled, Consumed. The
-- frontend's BATCH_STATUSES array already uses all five, so this fills the
-- gap that caused 400s when operators tried to mark a batch as 'quarantined'
-- or 'consumed'.
--
-- Requires Postgres ≥ 12 for transactional `ALTER TYPE ADD VALUE`.
-- On Postgres < 12, this migration must be split into a separate
-- transaction (the new value is not usable in the same transaction block).
-- See https://www.postgresql.org/docs/15/sql-createtype.html
ALTER TYPE batch_status ADD VALUE IF NOT EXISTS 'quarantined';
ALTER TYPE batch_status ADD VALUE IF NOT EXISTS 'consumed';
