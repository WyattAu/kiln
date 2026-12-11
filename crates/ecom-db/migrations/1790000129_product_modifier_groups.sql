-- Modifier option groups (Wave E1: proper customize-your-dish model).
--
-- Extends the flat `product_extras` catalog with structured groups:
-- "Choose a side (required, pick 1)", "Add drinks (optional, up to 3)".
-- Each group owns options with a price delta; order validation enforces
-- required/min/max server-side. Selections are snapshotted into
-- order_items.extras JSONB at order time (names + deltas frozen), so
-- later catalog edits never rewrite history.

CREATE TABLE IF NOT EXISTS public.product_modifier_groups (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    product_id UUID NOT NULL REFERENCES public.products(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    required BOOLEAN NOT NULL DEFAULT false,
    min_select INTEGER NOT NULL DEFAULT 0 CHECK (min_select >= 0),
    max_select INTEGER NOT NULL DEFAULT 0 CHECK (max_select >= 0), -- 0 = unlimited
    sort INTEGER NOT NULL DEFAULT 0,
    is_active BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_product_modifier_groups_product
    ON public.product_modifier_groups (product_id, sort)
    WHERE is_active = true;

CREATE TABLE IF NOT EXISTS public.product_modifier_options (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    group_id UUID NOT NULL REFERENCES public.product_modifier_groups(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    price_delta NUMERIC(10,2) NOT NULL DEFAULT 0 CHECK (price_delta >= 0),
    sort INTEGER NOT NULL DEFAULT 0,
    is_active BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_product_modifier_options_group
    ON public.product_modifier_options (group_id, sort)
    WHERE is_active = true;
