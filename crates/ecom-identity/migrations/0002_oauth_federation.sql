-- Kiln ID 0002: OAuth2/OIDC federation primitives.
--
-- Brands (homebite, KP, future services) are OAuth clients. The login
-- flow: brand redirects to Kiln ID /authorize (code + PKCE) → Kiln ID
-- authenticates the user (its own /auth compat surface or hosted page)
-- → redirect back with a code → brand exchanges at /token → brand
-- validates the identity JWT via /jwks and maps `sub` to its local
-- business user row.
--
-- Credentials here are client credentials, not user credentials.

CREATE TABLE IF NOT EXISTS public.id_oauth_clients (
    id UUID PRIMARY KEY,
    client_id TEXT NOT NULL UNIQUE,
    client_secret_hash TEXT NOT NULL,
    name TEXT NOT NULL,
    brand TEXT NOT NULL,
    redirect_uris JSONB NOT NULL DEFAULT '[]'::jsonb,
    -- Which scopes this client may request: identity, email, mfa_status.
    scopes JSONB NOT NULL DEFAULT '["identity","email"]'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_at TIMESTAMPTZ
);

CREATE TABLE IF NOT EXISTS public.id_oauth_codes (
    id UUID PRIMARY KEY,
    -- SHA-256 of the one-time code (codes are shown once, stored hashed —
    -- same rule as locker pickup codes).
    code_hash TEXT NOT NULL UNIQUE,
    client_id TEXT NOT NULL REFERENCES public.id_oauth_clients (client_id) ON DELETE CASCADE,
    user_id UUID NOT NULL REFERENCES public.id_users (id) ON DELETE CASCADE,
    redirect_uri TEXT NOT NULL,
    pkce_challenge TEXT,
    pkce_method TEXT NOT NULL DEFAULT 'S256',
    scopes JSONB NOT NULL DEFAULT '[]'::jsonb,
    expires_at TIMESTAMPTZ NOT NULL,
    used_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_id_oauth_codes_client
    ON public.id_oauth_codes (client_id, expires_at);
