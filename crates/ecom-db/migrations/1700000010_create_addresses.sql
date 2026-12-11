CREATE TABLE IF NOT EXISTS public.addresses (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid REFERENCES public.users(id),
    label text NOT NULL DEFAULT '',
    line1 text NOT NULL,
    line2 text,
    city text NOT NULL,
    county text,
    postcode text NOT NULL,
    country text NOT NULL DEFAULT 'GB',
    is_default boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_addresses_user ON public.addresses (user_id);
