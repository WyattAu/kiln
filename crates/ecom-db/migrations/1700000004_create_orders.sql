CREATE TABLE IF NOT EXISTS public.orders (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_number text UNIQUE NOT NULL,
    email text NOT NULL,
    first_name text NOT NULL DEFAULT '',
    last_name text NOT NULL DEFAULT '',
    phone text,
    notes text,
    subtotal decimal(10,2) NOT NULL DEFAULT 0.00,
    shipping_cost decimal(10,2) NOT NULL DEFAULT 0.00,
    total decimal(10,2) NOT NULL DEFAULT 0.00,
    status public.order_status NOT NULL DEFAULT 'pending_payment',
    secure_token uuid NOT NULL DEFAULT gen_random_uuid(),
    shipping_address jsonb,
    billing_address jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS public.order_items (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
    product_variant_id uuid NOT NULL REFERENCES public.product_variants(id),
    product_name text NOT NULL,
    variant_name text NOT NULL,
    price decimal(10,2) NOT NULL DEFAULT 0.00,
    quantity integer NOT NULL DEFAULT 1,
    batch_id uuid REFERENCES public.batches(id),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_orders_email ON public.orders (email);
CREATE INDEX IF NOT EXISTS idx_orders_status ON public.orders (status);
CREATE INDEX IF NOT EXISTS idx_orders_token ON public.orders (secure_token);
CREATE INDEX IF NOT EXISTS idx_orders_number ON public.orders (order_number);
CREATE INDEX IF NOT EXISTS idx_order_items_order ON public.order_items (order_id);
