-- Email change (dual-confirm): single-use token ledger.
CREATE TABLE IF NOT EXISTS public.auth_email_changes (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id      uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,
    old_email    text NOT NULL,
    new_email    text NOT NULL,
    -- SHA-256 of the confirmation token (single-use enforcement).
    token_hash   text NOT NULL UNIQUE,
    expires_at   timestamptz NOT NULL,
    confirmed_at timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_auth_email_changes_user
    ON public.auth_email_changes (user_id)
    WHERE confirmed_at IS NULL;
