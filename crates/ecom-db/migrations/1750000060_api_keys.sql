-- API keys — manage partner/integration access.
CREATE TABLE IF NOT EXISTS public.api_keys (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    key_hash        text NOT NULL UNIQUE,    -- SHA-256 hash of the API key
    key_prefix      text NOT NULL,           -- First 8 chars for display (e.g., "kp_live_...")
    name            text NOT NULL,           -- Human-readable name
    user_id         uuid REFERENCES public.users(id),
    permissions     text[] DEFAULT '{}',     -- ['products:read', 'orders:read', etc.]
    is_active       boolean NOT NULL DEFAULT true,
    last_used_at    timestamptz,
    expires_at      timestamptz,
    created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_api_keys_hash ON public.api_keys (key_hash);
CREATE INDEX IF NOT EXISTS idx_api_keys_user ON public.api_keys (user_id);

-- API key usage tracking.
CREATE TABLE IF NOT EXISTS public.api_key_usage (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    key_id          uuid NOT NULL REFERENCES public.api_keys(id) ON DELETE CASCADE,
    endpoint        text NOT NULL,
    method          text NOT NULL,
    status_code     integer NOT NULL,
    response_time_ms integer,
    created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_api_key_usage_key ON public.api_key_usage (key_id);
CREATE INDEX IF NOT EXISTS idx_api_key_usage_created ON public.api_key_usage (created_at DESC);
