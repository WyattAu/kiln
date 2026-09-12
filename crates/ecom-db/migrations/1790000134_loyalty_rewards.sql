-- Loyalty rewards catalog + vouchers (Wave F5).
--
-- Tiers (bronze/silver/gold/platinum) and earn rates already exist on
-- loyalty_accounts. This adds the spend side: a small catalog of
-- claimable rewards (free delivery / fixed amount off) issued as
-- single-use voucher codes redeemable at checkout via `voucher_code`.

CREATE TABLE IF NOT EXISTS public.loyalty_rewards (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    points_cost INTEGER NOT NULL CHECK (points_cost > 0),
    kind TEXT NOT NULL CHECK (kind IN ('delivery', 'amount')),
    value_pence INTEGER NOT NULL DEFAULT 0 CHECK (value_pence >= 0),
    is_active BOOLEAN NOT NULL DEFAULT true,
    sort INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS public.loyalty_vouchers (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code TEXT NOT NULL UNIQUE,
    user_id UUID NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,
    reward_id UUID NOT NULL REFERENCES public.loyalty_rewards(id),
    kind TEXT NOT NULL CHECK (kind IN ('delivery', 'amount')),
    value_pence INTEGER NOT NULL DEFAULT 0 CHECK (value_pence >= 0),
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'used', 'expired')),
    order_id UUID REFERENCES public.orders(id) ON DELETE SET NULL,
    expires_at TIMESTAMPTZ NOT NULL DEFAULT now() + interval '90 days',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_loyalty_vouchers_user
    ON public.loyalty_vouchers (user_id, status);

-- Seed the launch catalog (idempotent on code).
INSERT INTO public.loyalty_rewards (code, name, description, points_cost, kind, value_pence, sort)
VALUES
    ('free-delivery', 'Free delivery', 'One order delivered to your pickup point free', 300, 'delivery', 0, 0),
    ('five-off', '£5 off', '£5 off your next order', 450, 'amount', 500, 1),
    ('two-off', '£2 off', '£2 off your next order', 200, 'amount', 200, 2)
ON CONFLICT (code) DO NOTHING;
