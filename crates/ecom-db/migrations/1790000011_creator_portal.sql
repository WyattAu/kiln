-- Creator portal: customers apply with social links; approved creators
-- earn store credit (extra refund quota) from referred sales + admin bonuses.
CREATE TABLE IF NOT EXISTS public.creator_profiles (
    user_id       UUID PRIMARY KEY REFERENCES public.users(id) ON DELETE CASCADE,
    status        TEXT NOT NULL DEFAULT 'pending'
                  CHECK (status IN ('pending', 'approved', 'rejected')),
    -- [{platform, url, handle}] — at least one required at apply time.
    social_links  JSONB NOT NULL DEFAULT '[]'::jsonb,
    audience_size TEXT,
    niche         TEXT,
    -- Denormalized display handle of the primary platform.
    display_name  TEXT,
    reviewed_by   UUID REFERENCES public.users(id),
    reviewed_at   TIMESTAMPTZ,
    review_note   TEXT,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_creator_profiles_status ON public.creator_profiles (status);

-- Ledger reason for auto-commissions and manual bonuses.
ALTER TABLE public.store_credit_transactions DROP CONSTRAINT IF EXISTS store_credit_transactions_reason_check;
ALTER TABLE public.store_credit_transactions ADD CONSTRAINT store_credit_transactions_reason_check
    CHECK (reason IN ('refund', 'redemption', 'release', 'adjustment', 'admin_grant', 'creator_earning'));
