-- PayPal payment tracking table.
CREATE TABLE IF NOT EXISTS public.paypal_payments (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
    paypal_order_id text NOT NULL UNIQUE,
    capture_id text,
    amount bigint NOT NULL,  -- pence
    currency text NOT NULL DEFAULT 'gbp',
    status text NOT NULL DEFAULT 'created',
    payer_email text,
    payer_name text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    captured_at timestamptz
);
CREATE INDEX IF NOT EXISTS idx_paypal_payments_order ON public.paypal_payments (order_id);

-- Product tier pricing (bulk quantity breaks).
CREATE TABLE IF NOT EXISTS public.product_tier_pricing (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    product_id uuid NOT NULL REFERENCES public.products(id) ON DELETE CASCADE,
    variant_id uuid REFERENCES public.product_variants(id) ON DELETE CASCADE,
    min_quantity integer NOT NULL DEFAULT 1,
    max_quantity integer,
    discount_percent numeric(5,2) NOT NULL,  -- e.g., 10.00 = 10% off
    label text,  -- e.g., "Bulk 10+", "Wholesale"
    is_active boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_tier_pricing_product ON public.product_tier_pricing (product_id) WHERE is_active = true;
CREATE INDEX IF NOT EXISTS idx_tier_pricing_variant ON public.product_tier_pricing (variant_id) WHERE is_active = true;

-- Customer groups.
CREATE TABLE IF NOT EXISTS public.customer_groups (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name text NOT NULL UNIQUE,
    description text,
    discount_percent numeric(5,2) NOT NULL DEFAULT 0,
    tax_exempt boolean NOT NULL DEFAULT false,
    payment_terms text,  -- e.g., 'net30', 'net60', NULL = immediate
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS public.user_group_assignments (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,
    group_id uuid NOT NULL REFERENCES public.customer_groups(id) ON DELETE CASCADE,
    assigned_by uuid REFERENCES public.users(id),
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (user_id, group_id)
);
CREATE INDEX IF NOT EXISTS idx_user_groups ON public.user_group_assignments (user_id);

-- RAG support: product embeddings for semantic search.
-- Requires pgvector extension.
CREATE EXTENSION IF NOT EXISTS vector;

CREATE TABLE IF NOT EXISTS public.product_embeddings (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    product_id uuid NOT NULL UNIQUE REFERENCES public.products(id) ON DELETE CASCADE,
    embedding vector(1536),  -- OpenAI text-embedding-3-small dimension
    content_text text,       -- the text that was embedded
    model text NOT NULL DEFAULT 'text-embedding-3-small',
    tokens integer,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_product_embeddings_vector
    ON public.product_embeddings USING ivfflat (embedding vector_cosine_ops)
    WITH (lists = 100);
