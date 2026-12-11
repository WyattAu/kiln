CREATE TABLE IF NOT EXISTS public.batches (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    batch_number text UNIQUE NOT NULL,
    product_variant_id uuid NOT NULL REFERENCES public.product_variants(id),
    quantity integer NOT NULL DEFAULT 0,
    remaining_quantity integer NOT NULL DEFAULT 0,
    cost_price decimal(10,2) NOT NULL DEFAULT 0.00,
    manufacturing_date date,
    expiry_date date,
    status public.batch_status NOT NULL DEFAULT 'active',
    notes text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS public.batch_variant_stocks (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    batch_id uuid NOT NULL REFERENCES public.batches(id) ON DELETE CASCADE,
    product_variant_id uuid NOT NULL REFERENCES public.product_variants(id),
    quantity_assigned integer NOT NULL DEFAULT 0,
    quantity_remaining integer NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_batches_variant ON public.batches (product_variant_id);
CREATE INDEX IF NOT EXISTS idx_batches_status ON public.batches (status);
CREATE INDEX IF NOT EXISTS idx_batches_expiry ON public.batches (expiry_date);
CREATE INDEX IF NOT EXISTS idx_bvs_batch ON public.batch_variant_stocks (batch_id);
CREATE INDEX IF NOT EXISTS idx_bvs_variant ON public.batch_variant_stocks (product_variant_id);
