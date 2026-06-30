-- Migration: Fix schema gaps from peptide-web migration
-- Adds missing columns, tables, indexes, constraints, and enum values

-- ============================================================================
-- 1. ENUM FIXES: Add missing crypto coins
-- ============================================================================

ALTER TYPE public.crypto_coin ADD VALUE IF NOT EXISTS 'eurc' AFTER 'lusdt';
ALTER TYPE public.crypto_coin ADD VALUE IF NOT EXISTS 'tbtc' AFTER 'eurc';

-- ============================================================================
-- 2. PRODUCTS TABLE: Add missing columns
-- ============================================================================

ALTER TABLE public.products
    ADD COLUMN IF NOT EXISTS long_description text,
    ADD COLUMN IF NOT EXISTS category text NOT NULL DEFAULT 'Uncategorized',
    ADD COLUMN IF NOT EXISTS other_names jsonb NOT NULL DEFAULT '[]'::jsonb,
    ADD COLUMN IF NOT EXISTS hidden_names jsonb NOT NULL DEFAULT '[]'::jsonb,
    ADD COLUMN IF NOT EXISTS properties jsonb NOT NULL DEFAULT '{}'::jsonb,
    ADD COLUMN IF NOT EXISTS min_price decimal(10,2) NOT NULL DEFAULT 0.00,
    ADD COLUMN IF NOT EXISTS purity_label varchar(100);

-- ============================================================================
-- 3. PRODUCT_VARIANTS TABLE: Add missing columns
-- ============================================================================

ALTER TABLE public.product_variants
    ADD COLUMN IF NOT EXISTS mass smallint,
    ADD COLUMN IF NOT EXISTS image_url text;

-- ============================================================================
-- 4. BATCHES TABLE: Add missing columns
-- ============================================================================

ALTER TABLE public.batches
    ADD COLUMN IF NOT EXISTS lot_number text,
    ADD COLUMN IF NOT EXISTS purity_coa_url text,
    ADD COLUMN IF NOT EXISTS heavy_metals_coa_url text,
    ADD COLUMN IF NOT EXISTS endotoxin_coa_url text;

-- Add unique constraint on lot_number if not exists
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'batches_lot_number_unique'
    ) THEN
        ALTER TABLE public.batches ADD CONSTRAINT batches_lot_number_unique UNIQUE (lot_number);
    END IF;
END $$;

-- ============================================================================
-- 5. ORDERS TABLE: Add missing columns
-- ============================================================================

ALTER TABLE public.orders
    ADD COLUMN IF NOT EXISTS order_token text,
    ADD COLUMN IF NOT EXISTS customer_email text,
    ADD COLUMN IF NOT EXISTS customer_name text,
    ADD COLUMN IF NOT EXISTS customer_address text,
    ADD COLUMN IF NOT EXISTS age_verified boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS age_verified_at timestamptz,
    ADD COLUMN IF NOT EXISTS tracking_number text,
    ADD COLUMN IF NOT EXISTS tracking_carrier text,
    ADD COLUMN IF NOT EXISTS estimated_delivery text;

-- Add unique constraint on order_token
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'orders_order_token_unique'
    ) THEN
        ALTER TABLE public.orders ADD CONSTRAINT orders_order_token_unique UNIQUE (order_token);
    END IF;
END $$;

-- Backfill order_token from secure_token where missing
UPDATE public.orders SET order_token = secure_token::text WHERE order_token IS NULL;

-- ============================================================================
-- 6. PAYMENTS TABLE: Add missing columns
-- ============================================================================

ALTER TABLE public.payments
    ADD COLUMN IF NOT EXISTS locked_price decimal(20,8),
    ADD COLUMN IF NOT EXISTS locked_at timestamptz,
    ADD COLUMN IF NOT EXISTS address text;

-- Backfill address from payment_address where missing
UPDATE public.payments SET address = payment_address WHERE address IS NULL;

-- ============================================================================
-- 7. REFUNDS TABLE: Add missing columns
-- ============================================================================

ALTER TABLE public.refunds
    ADD COLUMN IF NOT EXISTS processed_at timestamptz,
    ADD COLUMN IF NOT EXISTS notes text;

-- ============================================================================
-- 8. SHIPMENTS TABLE: Add missing columns
-- ============================================================================

ALTER TABLE public.shipments
    ADD COLUMN IF NOT EXISTS service text,
    ADD COLUMN IF NOT EXISTS label_data text,
    ADD COLUMN IF NOT EXISTS shipment_id varchar(100);

-- ============================================================================
-- 9. CREATE MISSING TABLE: fena_payments
-- ============================================================================

CREATE TABLE IF NOT EXISTS public.fena_payments (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
    fena_payment_id text UNIQUE,
    amount decimal(10,2) NOT NULL DEFAULT 0.00,
    status text NOT NULL DEFAULT 'pending',
    checkout_url text,
    paid_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_fena_payments_order ON public.fena_payments (order_id);
CREATE INDEX IF NOT EXISTS idx_fena_payments_status ON public.fena_payments (status);

-- ============================================================================
-- 10. CREATE MISSING TABLE: refresh_tokens
-- ============================================================================

CREATE TABLE IF NOT EXISTS public.refresh_tokens (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    token text NOT NULL UNIQUE,
    user_id uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,
    email text NOT NULL,
    role public.user_role NOT NULL,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_refresh_tokens_user ON public.refresh_tokens (user_id);
CREATE INDEX IF NOT EXISTS idx_refresh_tokens_expires ON public.refresh_tokens (expires_at);

-- ============================================================================
-- 11. ADD MISSING INDEXES
-- ============================================================================

-- Products
CREATE INDEX IF NOT EXISTS idx_products_category ON public.products (category);
CREATE INDEX IF NOT EXISTS idx_products_active_rank ON public.products (is_active, popularity_rank) WHERE popularity_rank > 0;
CREATE INDEX IF NOT EXISTS idx_products_active_created ON public.products (is_active, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_products_min_price ON public.products (min_price);

-- Orders
CREATE INDEX IF NOT EXISTS idx_orders_created_at ON public.orders (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_orders_email_status ON public.orders (email, status);
CREATE INDEX IF NOT EXISTS idx_orders_order_token ON public.orders (order_token);

-- Payments
CREATE INDEX IF NOT EXISTS idx_payments_expires_pending ON public.payments (expires_at) WHERE status = 'pending';
CREATE INDEX IF NOT EXISTS idx_payments_status_expires ON public.payments (status, expires_at) WHERE status = 'pending';

-- Order items
CREATE INDEX IF NOT EXISTS idx_order_items_batch ON public.order_items (batch_id) WHERE batch_id IS NOT NULL;

-- Batches
CREATE INDEX IF NOT EXISTS idx_batches_product_expiry ON public.batches (product_variant_id, expiry_date);

-- Refunds
CREATE INDEX IF NOT EXISTS idx_refunds_created_at ON public.refunds (created_at);

-- Audit logs
CREATE INDEX IF NOT EXISTS idx_audit_action ON public.audit_logs (action);

-- ============================================================================
-- 12. ADD MISSING CHECK CONSTRAINTS
-- ============================================================================

-- Products
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_products_min_price_non_negative') THEN
        ALTER TABLE public.products ADD CONSTRAINT chk_products_min_price_non_negative CHECK (min_price >= 0);
    END IF;
END $$;

-- Product variants
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_variants_stock_non_negative') THEN
        ALTER TABLE public.product_variants ADD CONSTRAINT chk_variants_stock_non_negative CHECK (stock >= 0);
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_variants_price_positive') THEN
        ALTER TABLE public.product_variants ADD CONSTRAINT chk_variants_price_positive CHECK (price > 0);
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_variants_mass_positive') THEN
        ALTER TABLE public.product_variants ADD CONSTRAINT chk_variants_mass_positive CHECK (mass > 0);
    END IF;
END $$;

-- Order items
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_order_items_quantity_positive') THEN
        ALTER TABLE public.order_items ADD CONSTRAINT chk_order_items_quantity_positive CHECK (quantity > 0);
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_order_items_price_positive') THEN
        ALTER TABLE public.order_items ADD CONSTRAINT chk_order_items_price_positive CHECK (price > 0);
    END IF;
END $$;

-- Orders
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_orders_total_non_negative') THEN
        ALTER TABLE public.orders ADD CONSTRAINT chk_orders_total_non_negative CHECK (total >= 0);
    END IF;
END $$;

-- Batches
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_batches_quantity_non_negative') THEN
        ALTER TABLE public.batches ADD CONSTRAINT chk_batches_quantity_non_negative CHECK (quantity >= 0);
    END IF;
END $$;

-- Payments
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_payments_confirmations_non_negative') THEN
        ALTER TABLE public.payments ADD CONSTRAINT chk_payments_confirmations_non_negative CHECK (confirmations >= 0);
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_payments_required_confirmations_positive') THEN
        ALTER TABLE public.payments ADD CONSTRAINT chk_payments_required_confirmations_positive CHECK (required_confirmations > 0);
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_payments_amount_positive') THEN
        ALTER TABLE public.payments ADD CONSTRAINT chk_payments_amount_positive CHECK (amount > 0);
    END IF;
END $$;

-- Batch variant stocks
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_bvs_quantity_non_negative') THEN
        ALTER TABLE public.batch_variant_stocks ADD CONSTRAINT chk_bvs_quantity_non_negative CHECK (quantity_assigned >= 0);
    END IF;
END $$;

-- Refunds
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_refunds_amount_positive') THEN
        ALTER TABLE public.refunds ADD CONSTRAINT chk_refunds_amount_positive CHECK (amount > 0);
    END IF;
END $$;

-- Fena payments
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_fena_amount_positive') THEN
        ALTER TABLE public.fena_payments ADD CONSTRAINT chk_fena_amount_positive CHECK (amount > 0);
    END IF;
END $$;
