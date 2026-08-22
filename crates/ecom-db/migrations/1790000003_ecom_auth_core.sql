-- ecom-auth: sessions, MFA factors, login lockout, email verification,
-- and the api_keys hash fix.
--
-- Sessions back the stateless JWTs with a revocation + refresh-family
-- reuse-detection store.

-- ── Sessions ────────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS public.auth_sessions (
    id          uuid PRIMARY KEY,
    user_id     uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,
    family_id   uuid NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    expires_at  timestamptz NOT NULL,
    revoked_at  timestamptz,
    user_agent  text,
    ip          text
);

CREATE INDEX IF NOT EXISTS idx_auth_sessions_user
    ON public.auth_sessions (user_id)
    WHERE revoked_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_auth_sessions_family
    ON public.auth_sessions (family_id);

-- Consumed refresh-token ids within a family (reuse detection).
CREATE TABLE IF NOT EXISTS public.auth_refresh_uses (
    family_id   uuid NOT NULL,
    jti         uuid NOT NULL,
    used_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (family_id, jti)
);

-- ── MFA factors ─────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS public.auth_mfa_factors (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id     uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,
    kind        text NOT NULL CHECK (kind IN ('totp', 'webauthn', 'recovery', 'webauthn_challenge')),
    -- TOTP: AES-GCM encrypted base32 secret. WebAuthn: serialized credential.
    -- Recovery: SHA-256 hashed code.
    payload     text NOT NULL,
    label       text,
    confirmed_at timestamptz,
    -- Passkey grace tracking (staff pipeline).
    grace_deadline timestamptz,
    last_used_at timestamptz,
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_auth_mfa_user
    ON public.auth_mfa_factors (user_id)
    WHERE confirmed_at IS NOT NULL;

-- ── Login lockout (per account) ─────────────────────────────────────
CREATE TABLE IF NOT EXISTS public.auth_login_attempts (
    user_id     uuid PRIMARY KEY REFERENCES public.users(id) ON DELETE CASCADE,
    failed_count integer NOT NULL DEFAULT 0,
    locked_until timestamptz,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

-- ── Email verification ──────────────────────────────────────────────
ALTER TABLE public.users
    ADD COLUMN IF NOT EXISTS email_verified_at timestamptz;

-- ── API keys hash fix ───────────────────────────────────────────────
-- The original migration stored a random UUID as key_hash (not a hash of
-- the key). Widen and re-document; stale rows are unusable either way and
-- get deactivated.
ALTER TABLE public.api_keys
    ALTER COLUMN key_hash DROP IDENTITY IF EXISTS;
UPDATE public.api_keys
    SET is_active = false
    WHERE key_hash LIKE '%-%' AND LENGTH(key_hash) = 36; -- UUID-shaped garbage
