-- Batch HPLC assay purity value (v1.108.0).
--
-- Nullable per-batch purity, loaded by the operator from the published
-- Janoshik certificate. Surfaced on /api/v1/products/{slug}/full batch
-- cards, /api/v1/batches/lookup/{batch_number}, and the public
-- certifications batch index. Additive + idempotent; lib.rs startup DDL
-- re-applies the same ALTER as a checksum-mismatch safety net.
ALTER TABLE batches ADD COLUMN IF NOT EXISTS purity NUMERIC(5, 2);
