-- Group ordering (Wave F1): shared baskets with per-participant items.
--
-- Host opens a session at one vendor (single-vendor cart rule stands);
-- participants join by 6-char code and add their own lines; the host
-- places ONE combined order. Session/participant/item totals must
-- reconcile at placement (order.total == SUM(participant.added_total)).
--
-- KP-safe: no FK to food-ops-only tables (locker_site_id is a bare
-- UUID — locker sites are boot-patched marketplace state, and group
-- sessions are gated behind the `group_order` feature flag anyway).

CREATE TABLE IF NOT EXISTS public.group_order_sessions (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    vendor_id UUID NOT NULL REFERENCES public.vendors(id) ON DELETE CASCADE,
    code TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL DEFAULT 'open'
        CHECK (status IN ('open', 'ordering', 'placed', 'expired', 'cancelled')),
    host_email TEXT NOT NULL,
    host_name TEXT NOT NULL DEFAULT '',
    host_token UUID NOT NULL DEFAULT gen_random_uuid(),
    fulfilment_method TEXT NOT NULL DEFAULT 'collection',
    locker_site_id UUID,
    placed_order_id UUID REFERENCES public.orders(id) ON DELETE SET NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_group_sessions_vendor
    ON public.group_order_sessions (vendor_id, status);

CREATE TABLE IF NOT EXISTS public.group_order_participants (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    session_id UUID NOT NULL REFERENCES public.group_order_sessions(id) ON DELETE CASCADE,
    display_name TEXT NOT NULL,
    token UUID NOT NULL DEFAULT gen_random_uuid(),
    added_total NUMERIC(10,2) NOT NULL DEFAULT 0 CHECK (added_total >= 0),
    payment_status TEXT NOT NULL DEFAULT 'unpaid'
        CHECK (payment_status IN ('unpaid', 'paid', 'failed')),
    payment_method TEXT NOT NULL DEFAULT 'counter',
    stripe_payment_intent_id TEXT,
    joined_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (session_id, display_name)
);

CREATE TABLE IF NOT EXISTS public.group_order_items (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    session_id UUID NOT NULL REFERENCES public.group_order_sessions(id) ON DELETE CASCADE,
    participant_id UUID NOT NULL REFERENCES public.group_order_participants(id) ON DELETE CASCADE,
    product_variant_id UUID NOT NULL REFERENCES public.product_variants(id),
    product_name TEXT NOT NULL,
    variant_name TEXT NOT NULL,
    -- Unit price INCLUDING extras/modifier deltas, frozen at add time.
    price NUMERIC(10,2) NOT NULL CHECK (price >= 0),
    quantity INTEGER NOT NULL CHECK (quantity > 0),
    notes TEXT,
    extras JSONB NOT NULL DEFAULT '[]'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_group_items_participant
    ON public.group_order_items (participant_id);
CREATE INDEX IF NOT EXISTS idx_group_items_session
    ON public.group_order_items (session_id);
