-- Enhance batch tracking with manufacturer info, test methods, certificates, and status history

ALTER TABLE batches ADD COLUMN IF NOT EXISTS manufacturer TEXT;
ALTER TABLE batches ADD COLUMN IF NOT EXISTS manufacturing_facility TEXT;
ALTER TABLE batches ADD COLUMN IF NOT EXISTS test_methods JSONB DEFAULT '[]'::jsonb;
ALTER TABLE batches ADD COLUMN IF NOT EXISTS certificates JSONB DEFAULT '[]'::jsonb;
ALTER TABLE batches ADD COLUMN IF NOT EXISTS status_history JSONB DEFAULT '[]'::jsonb;
