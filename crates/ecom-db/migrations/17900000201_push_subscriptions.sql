-- Web Push subscriptions (customers + couriers).
-- One row per (user, endpoint): browsers dedupe by endpoint automatically.
CREATE TABLE IF NOT EXISTS public.push_subscriptions (
    id UUID PRIMARY KEY,
    user_id UUID REFERENCES public.users(id) ON DELETE CASCADE,
    -- Rider subscriptions carry the rider profile id instead.
    rider_profile_id UUID REFERENCES public.rider_profiles(id) ON DELETE CASCADE,
    endpoint TEXT NOT NULL UNIQUE,
    p256dh TEXT NOT NULL,
    auth TEXT NOT NULL,
    user_agent TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at TIMESTAMPTZ,
    CONSTRAINT push_owner CHECK (
        (user_id IS NOT NULL AND rider_profile_id IS NULL)
        OR (user_id IS NULL AND rider_profile_id IS NOT NULL)
    )
);

CREATE INDEX IF NOT EXISTS idx_push_subs_user ON public.push_subscriptions (user_id);
CREATE INDEX IF NOT EXISTS idx_push_subs_rider ON public.push_subscriptions (rider_profile_id);
