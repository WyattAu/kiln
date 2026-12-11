-- Fresh-chain dependency tables.
--
-- The canonical creators of these tables sort AFTER files that reference
-- them (promo_codes consumers start at 1750000000 but 1790000016 creates
-- it; store_credit consumers start at 1790000011 but 1790000017 creates
-- it; rider_profiles at 1790000112 needs dispatch_zones which no migration
-- creates). On long-lived databases the boot patches in ecom-db/src/lib.rs
-- paper over the gap; on FRESH databases the chain aborted. This file
-- creates the dependencies idempotently ahead of every consumer — the
-- later canonical CREATE TABLE IF NOT EXISTS statements become no-ops.

-- ── promo_codes (DDL from 1790000016, which sorts later) ──────────────
CREATE TABLE IF NOT EXISTS public.promo_codes (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    code text UNIQUE NOT NULL,
    description text,
    discount_type text NOT NULL,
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
    CONSTRAINT chk_promo_pct_range CHECK (
        discount_type <> 'percentage' OR (discount_value >= 0 AND discount_value <= 100)
    ),
    CONSTRAINT chk_promo_nonneg_value CHECK (discount_value >= 0)
);
CREATE INDEX IF NOT EXISTS idx_promo_codes_code ON public.promo_codes (code);
CREATE INDEX IF NOT EXISTS idx_promo_codes_active ON public.promo_codes (is_active);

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

-- ── store credit (DDL from 1790000017, which sorts later; 1790000011
--    widens the reason check before that) ─────────────────────────────
CREATE TABLE IF NOT EXISTS public.store_credit_accounts (
    user_id     uuid PRIMARY KEY REFERENCES public.users(id) ON DELETE CASCADE,
    balance     decimal(10,2) NOT NULL DEFAULT 0 CHECK (balance >= 0),
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS public.store_credit_transactions (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id       uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,
    amount        decimal(10,2) NOT NULL,
    balance_after decimal(10,2) NOT NULL,
    reason        text NOT NULL CHECK (reason IN ('refund', 'redemption', 'release', 'adjustment', 'admin_grant')),
    order_id      uuid REFERENCES public.orders(id),
    refund_id     uuid REFERENCES public.refunds(id),
    note          text,
    created_at    timestamptz NOT NULL DEFAULT now()
);

-- ── dispatch_zones (referenced by 1790000112.rider_profiles.zone_id;
--    no migration creates it. Minimal shape per routes/dispatch.rs usage;
--    food-ops-only table — inert in commerce deployments.) ────────────
CREATE TABLE IF NOT EXISTS public.dispatch_zones (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name       text NOT NULL,
    area       text,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- ── orders.invoice_number (referenced by 1789000001's partial index;
--    created nowhere in the chain — exists on long-lived databases via
--    the boot patches) ─────────────────────────────────────────────────
ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS invoice_number TEXT;

-- ── batches.constituents (referenced by 1790000006's backfill UPDATE;
--    created nowhere in the chain — boot-patched on long-lived DBs) ────
ALTER TABLE public.batches ADD COLUMN IF NOT EXISTS constituents JSONB DEFAULT '[]'::jsonb;
