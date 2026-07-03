-- Bacs Direct Debit provider tables (provider-agnostic).
-- Supports any UK Bacs-approved DD bureau (SmartDebit, London & Zurich, etc.)
-- Configured via BACS_DD_API_BASE + BACS_DD_API_KEY env vars.

-- Mandates: customer authorizes recurring DD once, stored for subscription billing.
CREATE TABLE IF NOT EXISTS public.bacs_dd_mandates (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    subscription_id uuid REFERENCES public.subscriptions(id) ON DELETE CASCADE,
    user_id uuid REFERENCES public.users(id) ON DELETE SET NULL,
    mandate_reference text NOT NULL UNIQUE,  -- provider-specific reference (e.g., SMART-12345)
    provider text NOT NULL DEFAULT 'bacs',   -- smartdebit | lzu | custom
    account_name text,
    status text NOT NULL DEFAULT 'active',   -- active | cancelled | failed
    created_at timestamptz NOT NULL DEFAULT now(),
    cancelled_at timestamptz
);
CREATE INDEX IF NOT EXISTS idx_bacs_dd_mandates_sub ON public.bacs_dd_mandates (subscription_id) WHERE status = 'active';

-- Payments: individual DD charges against a mandate.
CREATE TABLE IF NOT EXISTS public.bacs_dd_payments (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
    mandate_id uuid REFERENCES public.bacs_dd_mandates(id) ON DELETE SET NULL,
    provider_payment_id text UNIQUE,         -- provider's transaction reference
    amount bigint NOT NULL,                   -- pence
    currency text NOT NULL DEFAULT 'gbp',
    status text NOT NULL DEFAULT 'pending',  -- pending | submitted | cleared | failed
    charge_date date,                         -- expected Bacs clearing date (3 working days)
    failure_reason text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    cleared_at timestamptz
);
CREATE INDEX IF NOT EXISTS idx_bacs_dd_payments_order ON public.bacs_dd_payments (order_id);
CREATE INDEX IF NOT EXISTS idx_bacs_dd_payments_status ON public.bacs_dd_payments (status) WHERE status IN ('pending', 'submitted');
