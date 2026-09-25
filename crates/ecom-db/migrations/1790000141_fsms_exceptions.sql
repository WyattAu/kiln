-- FSMS-05 exception log (food-safety management system).
--
-- Records every food-safety-relevant exception: locker door faults,
-- hold-temperature excursions, allocation blocks. Operator-facing
-- evidence for the EHO pack (docs/food-safety-manual FSMS-05) and the
-- compliance dashboard. Immutable after insert — corrections are new
-- rows, never edits.

CREATE TABLE IF NOT EXISTS public.fsms_exceptions (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    kind TEXT NOT NULL CHECK (kind IN (
        'door_fault', 'temp_excursion', 'allocation_blocked', 'other'
    )),
    locker_site_id UUID REFERENCES public.locker_sites(id) ON DELETE SET NULL,
    door_label TEXT,
    zone TEXT,
    observed_celsius NUMERIC(5, 1),
    detail TEXT NOT NULL,
    order_id UUID REFERENCES public.orders(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_fsms_exceptions_created
    ON public.fsms_exceptions (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_fsms_exceptions_kind
    ON public.fsms_exceptions (kind, created_at DESC);
