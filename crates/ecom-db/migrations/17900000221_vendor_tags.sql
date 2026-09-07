-- Vendor cuisine + curated tags for marketplace discovery cards.
-- cuisine: free text (Italian, Sichuan, …). tags: curated badges
-- (halal, family-friendly, late-night, …) managed in admin.
ALTER TABLE public.vendors
    ADD COLUMN IF NOT EXISTS cuisine TEXT,
    ADD COLUMN IF NOT EXISTS tags TEXT[] NOT NULL DEFAULT '{}';

CREATE INDEX IF NOT EXISTS idx_vendors_tags ON public.vendors USING GIN (tags);
