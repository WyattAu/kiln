-- Phase 3: Drop dead batch_variant_stocks table
--
-- This table was never written to by any application code.
-- The recalculation was fixed in v1.20.0 to read from `batches`
-- directly. After 1+ week of production verification, safe to drop.

DROP TABLE IF EXISTS batch_variant_stocks CASCADE;
