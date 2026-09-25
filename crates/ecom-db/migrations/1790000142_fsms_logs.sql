-- FSMS routine logs (food-safety management system, FSMS-02/03/04/06).
--
-- Routine operational records (vs fsms_exceptions, which holds fault
-- evidence): batch handovers with probe temps, transport depart/arrive
-- logs, cleaning sign-offs, customer complaints. Every row is a signed
-- attestation — immutable after insert like the exceptions table, so
-- the EHO pack is append-only evidence.
--
-- Kinds:
--   handover       — batch handover with core/probe temperature + time
--   transport      — depart/arrive timestamps + box temp per leg
--   probe_temp     — scheduled probe reading (zone, °C, timestamp)
--   cleaning       — cleaning sign-off (who, what, when)
--   complaint      — customer complaint intake (linked order if known)

CREATE TABLE IF NOT EXISTS public.fsms_logs (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    kind TEXT NOT NULL CHECK (kind IN (
        'handover', 'transport', 'probe_temp', 'cleaning', 'complaint'
    )),
    locker_site_id UUID REFERENCES public.locker_sites(id) ON DELETE SET NULL,
    vendor_id UUID REFERENCES public.vendors(id) ON DELETE SET NULL,
    order_id UUID REFERENCES public.orders(id) ON DELETE SET NULL,
    door_label TEXT,
    zone TEXT,
    observed_celsius NUMERIC(5, 1),
    detail TEXT NOT NULL,
    recorded_by TEXT NOT NULL DEFAULT 'system',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_fsms_logs_created
    ON public.fsms_logs (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_fsms_logs_kind
    ON public.fsms_logs (kind, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_fsms_logs_site
    ON public.fsms_logs (locker_site_id, created_at DESC) WHERE locker_site_id IS NOT NULL;
