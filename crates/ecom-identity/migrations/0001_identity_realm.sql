-- Kiln ID 0001: core identity realm.
--
-- Kiln ID owns IDENTITY (credentials, sessions, MFA, OAuth clients) for
-- all Kiln deployments. It deliberately does NOT own business data:
-- roles, vendor scoping, orders, and consent-for-processing stay in each
-- brand's database, keyed by the identity `sub` (user id). One person =
-- one identity row; brand memberships live brand-side.

CREATE TABLE IF NOT EXISTS public.id_users (
    id UUID PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'active'
        CHECK (status IN ('active', 'disabled', 'erasure_pending', 'erased')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_id_users_status ON public.id_users (status);

CREATE TABLE IF NOT EXISTS public.id_sessions (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES public.id_users (id) ON DELETE CASCADE,
    family_id UUID NOT NULL,
    user_agent TEXT,
    ip TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    revoked_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_id_sessions_user
    ON public.id_sessions (user_id, revoked_at);

CREATE TABLE IF NOT EXISTS public.id_mfa_factors (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES public.id_users (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('totp', 'passkey', 'recovery')),
    -- TOTP secret / recovery hash — sealed client-side by ecom_auth::seal
    -- (AES-256-GCM, MFA_SECRET envelope) exactly as brand deployments do.
    payload TEXT NOT NULL,
    label TEXT,
    confirmed_at TIMESTAMPTZ,
    last_used_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_id_mfa_user
    ON public.id_mfa_factors (user_id, kind);

CREATE TABLE IF NOT EXISTS public.id_login_attempts (
    user_id UUID PRIMARY KEY REFERENCES public.id_users (id) ON DELETE CASCADE,
    failed_count INT NOT NULL DEFAULT 0,
    locked_until TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS public.id_audit (
    id UUID PRIMARY KEY,
    -- Salted subject hash (same pseudonymization rule as gdpr_audit):
    -- the trail survives erasure without re-identifying the subject.
    subject_hash TEXT,
    operation TEXT NOT NULL,
    actor TEXT NOT NULL,
    details JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_id_audit_subject
    ON public.id_audit (subject_hash, created_at);
