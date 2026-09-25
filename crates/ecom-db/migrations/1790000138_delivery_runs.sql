-- Phase 3: courier delivery runs + virtual locker sites.
--
-- Model: a courier (rider_profiles row) groups paid orders into a RUN.
-- Each run has pickup stops (one per restaurant with orders on the run)
-- followed by dropoff stops (one per order, at a locker site). Stops
-- advance with CAS transitions. Dropping an order generates a 6-digit
-- pickup access code (hashed here; plaintext goes to the buyer by email)
-- and transitions the order to ready_for_collection.
--
-- Locker sites are staffed pickup points (café counter, concierge) —
-- no compartment hardware in the pilot.

CREATE TABLE IF NOT EXISTS public.locker_sites (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    address JSONB NOT NULL DEFAULT '{}'::jsonb,
    lat DOUBLE PRECISION,
    lng DOUBLE PRECISION,
    hours JSONB NOT NULL DEFAULT '{}'::jsonb,
    instructions TEXT,
    status TEXT NOT NULL DEFAULT 'active',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS public.delivery_runs (
    id UUID PRIMARY KEY,
    rider_profile_id UUID NOT NULL REFERENCES public.rider_profiles (id),
    status TEXT NOT NULL DEFAULT 'planned',
    vehicle_note TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    started_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_delivery_runs_rider
    ON public.delivery_runs (rider_profile_id, status);

CREATE TABLE IF NOT EXISTS public.delivery_run_stops (
    id UUID PRIMARY KEY,
    run_id UUID NOT NULL REFERENCES public.delivery_runs (id) ON DELETE CASCADE,
    seq INT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('pickup', 'dropoff')),
    order_id UUID REFERENCES public.orders (id),
    locker_site_id UUID REFERENCES public.locker_sites (id),
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'collected', 'dropped', 'skipped', 'failed')),
    note TEXT,
    collected_at TIMESTAMPTZ,
    dropped_at TIMESTAMPTZ,
    -- Locker pickup access code: SHA-256 hex of the uppercased 6-digit code.
    access_code_hash TEXT,
    access_code_expires_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT stops_kind_target CHECK (
        (kind = 'pickup' AND order_id IS NOT NULL)
        OR (kind = 'dropoff' AND locker_site_id IS NOT NULL)
    )
);

CREATE INDEX IF NOT EXISTS idx_delivery_run_stops_run
    ON public.delivery_run_stops (run_id, seq);
CREATE INDEX IF NOT EXISTS idx_delivery_run_stops_order
    ON public.delivery_run_stops (order_id);

-- An order can sit on at most one non-terminal run at a time.
CREATE UNIQUE INDEX IF NOT EXISTS uq_active_stop_per_order
    ON public.delivery_run_stops (order_id)
    WHERE kind = 'pickup'
      AND status IN ('pending', 'collected');

-- Locker destination on orders (checkout chooses the site up front).
ALTER TABLE public.orders
    ADD COLUMN IF NOT EXISTS locker_site_id UUID REFERENCES public.locker_sites (id);
