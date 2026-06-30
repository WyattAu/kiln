CREATE TABLE IF NOT EXISTS public.payments (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL REFERENCES public.orders(id),
    coin public.crypto_coin NOT NULL,
    amount decimal(20,8) NOT NULL DEFAULT 0.00000000,
    wallet_address text NOT NULL,
    payment_address text NOT NULL,
    status public.payment_status NOT NULL DEFAULT 'pending',
    tx_hash text,
    confirmations integer NOT NULL DEFAULT 0,
    required_confirmations integer NOT NULL DEFAULT 3,
    expires_at timestamptz NOT NULL,
    confirmed_at timestamptz,
    exchange_rate decimal(20,8) NOT NULL DEFAULT 1.00000000,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_payments_order ON public.payments (order_id);
CREATE INDEX IF NOT EXISTS idx_payments_status ON public.payments (status);
CREATE INDEX IF NOT EXISTS idx_payments_tx_hash ON public.payments (tx_hash) WHERE tx_hash IS NOT NULL;
