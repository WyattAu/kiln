-- Promo codes table (was missing — repo existed but no migration).
-- Stores all coupon definitions with rules, caps, and validity windows.
CREATE TABLE IF NOT EXISTS public.promo_codes (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    code text UNIQUE NOT NULL,
    description text,
    discount_type text NOT NULL,  -- percentage | fixed_amount | free_shipping
    discount_value decimal(10,2) NOT NULL DEFAULT 0,
    min_order_amount decimal(10,2) NOT NULL DEFAULT 0,
    max_discount_amount decimal(10,2),
    max_uses integer,
    max_uses_per_customer integer NOT NULL DEFAULT 1,
    valid_from timestamptz NOT NULL DEFAULT now(),
    valid_until timestamptz,
    is_active boolean NOT NULL DEFAULT true,
    applicable_category text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    -- Sanity: percentage discount must be in [0, 100]; fixed/free_shipping must be >= 0.
    CONSTRAINT chk_promo_pct_range CHECK (
        discount_type <> 'percentage' OR (discount_value >= 0 AND discount_value <= 100)
    ),
    CONSTRAINT chk_promo_nonneg_value CHECK (discount_value >= 0)
);

CREATE INDEX IF NOT EXISTS idx_promo_codes_code ON public.promo_codes (code);
CREATE INDEX IF NOT EXISTS idx_promo_codes_active ON public.promo_codes (is_active);

-- Promo code usage tracking (one row per order using a promo).
-- UNIQUE(order_id) enforces at-most-one-promo-per-order at the DB level.
CREATE TABLE IF NOT EXISTS public.promo_code_usages (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    promo_code_id uuid NOT NULL REFERENCES public.promo_codes(id) ON DELETE CASCADE,
    order_id uuid NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
    user_email text NOT NULL,
    discount_applied decimal(10,2) NOT NULL DEFAULT 0,
    used_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (order_id),
    CONSTRAINT chk_promo_usage_nonneg CHECK (discount_applied >= 0)
);

CREATE INDEX IF NOT EXISTS idx_promo_usages_code ON public.promo_code_usages (promo_code_id);
CREATE INDEX IF NOT EXISTS idx_promo_usages_email ON public.promo_code_usages (user_email);

-- Add promo snapshot columns to orders table (denormalised for invoice/audit).
ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS promo_code_id uuid
    REFERENCES public.promo_codes(id) ON DELETE SET NULL;
ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS discount_amount decimal(10,2)
    NOT NULL DEFAULT 0
    CHECK (discount_amount >= 0);
ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS free_shipping boolean
    NOT NULL DEFAULT false;

-- Capture the affiliate referral code that was applied to an order
-- (separate from affiliate_referrals to keep the audit trail even when
-- an affiliate is later deactivated or the referral rejected).
ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS referral_code text;

-- ── Auto-sync affiliate referrals to order status changes ────────────
-- Maximum rigour: enforce commission lifecycle in the DB itself so any
-- code path (worker, admin UI, manual SQL) stays consistent.
--   * order delivered  -> referral auto-approved
--   * order cancelled  -> referral auto-rejected
--   * order refunded   -> referral auto-rejected (claw-back)
CREATE OR REPLACE FUNCTION public.sync_referral_on_order_status()
RETURNS TRIGGER AS $$
BEGIN
    IF (NEW.status = 'delivered' AND OLD.status IS DISTINCT FROM NEW.status) THEN
        UPDATE public.affiliate_referrals
           SET status = 'approved', approved_at = NOW()
         WHERE order_id = NEW.id AND status = 'pending';
    ELSIF (NEW.status IN ('cancelled', 'refunded')) THEN
        UPDATE public.affiliate_referrals
           SET status = 'rejected'
         WHERE order_id = NEW.id AND status IN ('pending', 'approved');
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_referral_status_sync ON public.orders;
CREATE TRIGGER trg_referral_status_sync
    AFTER UPDATE OF status ON public.orders
    FOR EACH ROW
    WHEN (NEW.status IS DISTINCT FROM OLD.status)
    EXECUTE FUNCTION public.sync_referral_on_order_status();
