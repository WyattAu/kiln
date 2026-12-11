-- Wishlist table: customers save products for later
CREATE TABLE IF NOT EXISTS public.wishlists (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,
    product_id uuid NOT NULL REFERENCES public.products(id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- One wishlist entry per user+product (prevents duplicates)
CREATE UNIQUE INDEX IF NOT EXISTS idx_wishlists_user_product
    ON public.wishlists (user_id, product_id);

-- Fast lookup by user
CREATE INDEX IF NOT EXISTS idx_wishlists_user
    ON public.wishlists (user_id) INCLUDE (product_id, created_at);

-- Notification preferences table: customer opt-in/opt-out per channel
CREATE TABLE IF NOT EXISTS public.notification_preferences (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL UNIQUE REFERENCES public.users(id) ON DELETE CASCADE,
    order_confirmations boolean NOT NULL DEFAULT true,
    shipping_notifications boolean NOT NULL DEFAULT true,
    marketing_promotional boolean NOT NULL DEFAULT false,
    reorder_reminders boolean NOT NULL DEFAULT true,
    review_requests boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- Auto-insert default preferences row when a user registers.
-- This trigger ensures every user always has a preferences row,
-- so the PATCH endpoint is an UPDATE (not UPSERT) in the common case.
CREATE OR REPLACE FUNCTION public.ensure_notification_preferences()
RETURNS TRIGGER AS $$
BEGIN
    INSERT INTO public.notification_preferences (user_id)
    VALUES (NEW.id)
    ON CONFLICT (user_id) DO NOTHING;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_ensure_notif_prefs ON public.users;
CREATE TRIGGER trg_ensure_notif_prefs
    AFTER INSERT ON public.users
    FOR EACH ROW
    EXECUTE FUNCTION public.ensure_notification_preferences();

-- Backfill preferences for existing users
INSERT INTO public.notification_preferences (user_id)
SELECT id FROM public.users u
WHERE NOT EXISTS (
    SELECT 1 FROM public.notification_preferences np WHERE np.user_id = u.id
);
