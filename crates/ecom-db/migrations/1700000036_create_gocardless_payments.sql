-- GoCardless Direct Debit payments table
-- Mirrors the fena_payments pattern with mandate support for recurring billing.

CREATE TABLE IF NOT EXISTS gocardless_payments (
    id                      uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id                uuid NOT NULL REFERENCES public.orders(id),
    gocardless_payment_id   text,                 -- "PM..." from GoCardless API
    mandate_id              text NOT NULL,         -- "MD..." from GoCardless API
    redirect_flow_id        text,                  -- "RE..." for initial mandate setup
    amount                  decimal(20,2) NOT NULL,
    currency                text NOT NULL DEFAULT 'GBP',
    status                  text NOT NULL DEFAULT 'pending_submission',
    charge_date             date,
    paid_at                 timestamptz,
    failed_at               timestamptz,
    created_at              timestamptz NOT NULL DEFAULT now(),
    updated_at              timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_gocardless_payments_order_id ON gocardless_payments (order_id);
CREATE INDEX IF NOT EXISTS idx_gocardless_payments_gc_id ON gocardless_payments (gocardless_payment_id);
CREATE INDEX IF NOT EXISTS idx_gocardless_payments_mandate ON gocardless_payments (mandate_id);
