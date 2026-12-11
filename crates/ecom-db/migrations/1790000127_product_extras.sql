-- Paid extras/modifiers per dish (feature: marketplace pilot).
--
-- product_extras: the vendor's extras catalog for a product ("Extra
-- sauce +£1.00"). order_items.extras: the customer's selections
-- snapshotted at order time (names + prices frozen, like the
-- product/variant name snapshot) so later catalog edits never rewrite
-- history.

CREATE TABLE IF NOT EXISTS public.product_extras (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    product_id UUID NOT NULL REFERENCES public.products(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    price NUMERIC(10,2) NOT NULL DEFAULT 0 CHECK (price >= 0),
    sort INTEGER NOT NULL DEFAULT 0,
    is_active BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_product_extras_product
    ON public.product_extras (product_id, sort)
    WHERE is_active = true;

ALTER TABLE public.order_items
    ADD COLUMN IF NOT EXISTS extras JSONB NOT NULL DEFAULT '[]'::jsonb;
