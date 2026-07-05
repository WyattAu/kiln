-- Wallid open banking payment tracking table.
CREATE TABLE IF NOT EXISTS public.wallid_payments (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
    wallid_payment_id text UNIQUE,
    amount bigint NOT NULL,          -- pence (minor units)
    currency text NOT NULL DEFAULT 'gbp',
    status text NOT NULL DEFAULT 'pending',  -- pending | completed | failed | expired
    checkout_url text,
    payer_name text,
    payer_reference text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    confirmed_at timestamptz
);

CREATE INDEX IF NOT EXISTS idx_wallid_payments_order ON public.wallid_payments (order_id);
CREATE INDEX IF NOT EXISTS idx_wallid_payments_status ON public.wallid_payments (status) WHERE status IN ('pending', 'completed');
