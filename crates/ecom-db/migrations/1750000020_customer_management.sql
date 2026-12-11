-- Customer metadata — extends the users table with e-commerce specific fields.
-- Tracks order history, spending, segments, and notes for each customer.
CREATE TABLE IF NOT EXISTS public.customer_metadata (
    user_id         uuid PRIMARY KEY REFERENCES public.users(id) ON DELETE CASCADE,
    total_orders    integer NOT NULL DEFAULT 0,
    total_spend     numeric(12,2) NOT NULL DEFAULT 0,
    first_order_at  timestamptz,
    last_order_at   timestamptz,
    tags            text[] DEFAULT '{}',
    notes           text,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_customer_metadata_total_spend ON public.customer_metadata (total_spend DESC);
CREATE INDEX IF NOT EXISTS idx_customer_metadata_last_order ON public.customer_metadata (last_order_at DESC NULLS LAST);
CREATE INDEX IF NOT EXISTS idx_customer_metadata_tags ON public.customer_metadata USING GIN (tags);

-- Stock adjustments — tracks manual inventory changes with reason and user.
CREATE TABLE IF NOT EXISTS public.stock_adjustments (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    product_id      uuid NOT NULL REFERENCES public.products(id) ON DELETE CASCADE,
    variant_id      uuid NOT NULL REFERENCES public.product_variants(id) ON DELETE CASCADE,
    quantity_change  integer NOT NULL,
    reason          text NOT NULL,
    adjusted_by     uuid REFERENCES public.users(id),
    created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_stock_adjustments_product ON public.stock_adjustments (product_id);
CREATE INDEX IF NOT EXISTS idx_stock_adjustments_variant ON public.stock_adjustments (variant_id);
CREATE INDEX IF NOT EXISTS idx_stock_adjustments_created ON public.stock_adjustments (created_at DESC);
