CREATE TABLE IF NOT EXISTS public.refunds (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL REFERENCES public.orders(id),
    payment_id uuid REFERENCES public.payments(id),
    amount decimal(10,2) NOT NULL DEFAULT 0.00,
    reason text NOT NULL DEFAULT '',
    status public.refund_status NOT NULL DEFAULT 'pending',
    processed_by uuid REFERENCES public.users(id),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_refunds_order ON public.refunds (order_id);
