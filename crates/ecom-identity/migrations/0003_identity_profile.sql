-- Kiln ID 0003: profile columns for the /auth compat surface + refresh
-- reuse detection.
--
-- Doctrine note: AUTHORIZATION (what a role may do) stays brand-side.
-- Identity carries the display profile and a default role ONLY because
-- the compat wire contract (`UserResponse`) and the `ecom_auth` token
-- claims include them; brand binaries remain the authority and re-map
-- locally during the migration window (milestone 4).

ALTER TABLE public.id_users ADD COLUMN IF NOT EXISTS first_name TEXT NOT NULL DEFAULT '';
ALTER TABLE public.id_users ADD COLUMN IF NOT EXISTS last_name TEXT NOT NULL DEFAULT '';
ALTER TABLE public.id_users ADD COLUMN IF NOT EXISTS role TEXT NOT NULL DEFAULT 'customer';
ALTER TABLE public.id_users ADD COLUMN IF NOT EXISTS email_verified_at TIMESTAMPTZ;

-- Refresh-token reuse detection — the same consumed-jti scheme as the
-- brand-side `auth_refresh_uses` (family_id + jti, recorded before the
-- family is validated; a repeat presentation revokes the family).
CREATE TABLE IF NOT EXISTS public.id_refresh_uses (
    family_id UUID NOT NULL,
    jti UUID NOT NULL,
    used_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (family_id, jti)
);

CREATE INDEX IF NOT EXISTS idx_id_refresh_uses_family
    ON public.id_refresh_uses (family_id);
