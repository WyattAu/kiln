-- Email marketing sync tracking (records last sync per customer).
CREATE TABLE IF NOT EXISTS public.email_marketing_sync (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    email text NOT NULL,
    synced_at timestamptz NOT NULL DEFAULT now(),
    segment text,
    success boolean NOT NULL DEFAULT true,
    UNIQUE (email)
);

-- Affiliate program tables.
CREATE TABLE IF NOT EXISTS public.affiliates (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid REFERENCES public.users(id) ON DELETE CASCADE,
    code text NOT NULL UNIQUE,           -- short referral code (e.g., "WYATT10")
    name text NOT NULL,
    commission_percent numeric(5,2) NOT NULL DEFAULT 10.00,
    is_active boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_affiliates_code ON public.affiliates (code) WHERE is_active = true;

CREATE TABLE IF NOT EXISTS public.affiliate_referrals (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    affiliate_id uuid NOT NULL REFERENCES public.affiliates(id) ON DELETE CASCADE,
    order_id uuid NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
    order_total decimal(10,2) NOT NULL,
    commission_amount decimal(10,2) NOT NULL,
    status text NOT NULL DEFAULT 'pending',  -- pending | approved | paid | rejected
    created_at timestamptz NOT NULL DEFAULT now(),
    approved_at timestamptz,
    paid_at timestamptz,
    UNIQUE (order_id)
);
CREATE INDEX IF NOT EXISTS idx_affiliate_referrals_status ON public.affiliate_referrals (status) WHERE status IN ('pending', 'approved');
