-- Phase 3b: durable GDPR operation audit trail.
--
-- Append-only record of erasure/export operations. The subject is stored
-- as a salted hash so the trail survives the erasure it describes without
-- remaining joinable to the person. No updates, no deletes by design
-- (retention sweep handles archival).

CREATE TABLE IF NOT EXISTS public.gdpr_audit (
    id UUID PRIMARY KEY,
    subject_hash TEXT NOT NULL,
    operation TEXT NOT NULL,
    actor TEXT NOT NULL,
    details JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_gdpr_audit_subject ON public.gdpr_audit (subject_hash, created_at);
