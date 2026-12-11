-- Create subscription_status enum idempotently.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_type WHERE typname = 'subscription_status' AND typnamespace = 'public'::regnamespace) THEN
        CREATE TYPE public.subscription_status AS ENUM ('active', 'paused', 'cancelled', 'expired', 'past_due');
    END IF;
END
$$;

CREATE TABLE IF NOT EXISTS public.subscriptions (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES public.users(id),
    variant_id UUID NOT NULL REFERENCES public.product_variants(id),
    quantity INTEGER NOT NULL CHECK (quantity > 0),
    cadence_days INTEGER NOT NULL CHECK (cadence_days IN (30, 60, 90)),
    status public.subscription_status NOT NULL DEFAULT 'active',
    price_locked DECIMAL(10, 2) NOT NULL,
    currency TEXT NOT NULL DEFAULT 'GBP',
    next_cycle_at TIMESTAMPTZ NOT NULL,
    paused_until TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    cancelled_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS subscriptions_next_cycle_idx
    ON public.subscriptions (next_cycle_at)
    WHERE status = 'active';

CREATE TABLE IF NOT EXISTS public.subscription_cycles (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    subscription_id UUID NOT NULL REFERENCES public.subscriptions(id),
    cycle_number INTEGER NOT NULL,
    order_id UUID REFERENCES public.orders(id),
    invoice_sent_at TIMESTAMPTZ,
    paid_at TIMESTAMPTZ,
    failed_at TIMESTAMPTZ,
    retry_count INTEGER NOT NULL DEFAULT 0,
    UNIQUE (subscription_id, cycle_number)
);

CREATE INDEX IF NOT EXISTS idx_subscription_cycles_subscription
    ON public.subscription_cycles (subscription_id);
