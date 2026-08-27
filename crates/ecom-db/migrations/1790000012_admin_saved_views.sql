-- Admin terminal: saved blotter views (filters/sort/columns per admin).
CREATE TABLE IF NOT EXISTS public.admin_saved_views (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    admin_user_id UUID NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,
    surface       TEXT NOT NULL,   -- 'orders' | 'payments' | 'customers' | …
    name          TEXT NOT NULL,
    view_config   JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (admin_user_id, surface, name)
);
CREATE INDEX IF NOT EXISTS idx_admin_views_admin_surface
    ON public.admin_saved_views (admin_user_id, surface);
