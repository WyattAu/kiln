-- App marketplace scaffold (G-PLATFORM-01 slice: apps + tokens).
--
-- Apps hold a client_id + SHA-256 secret hash; the token exchange
-- (client_credentials) issues opaque bearer tokens (SHA-256 hashed,
-- 1h TTL) carrying scopes. Scopes mirror the public API: products:read,
-- orders:read.

CREATE TABLE IF NOT EXISTS marketplace_apps (
    id                 uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name               text NOT NULL,
    client_id          text NOT NULL UNIQUE,
    client_secret_hash text NOT NULL,
    scopes             text[] NOT NULL DEFAULT '{products:read}',
    redirect_url       text,
    is_active          boolean NOT NULL DEFAULT true,
    created_at         timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS marketplace_tokens (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    app_id     uuid NOT NULL REFERENCES marketplace_apps(id) ON DELETE CASCADE,
    token_hash text NOT NULL UNIQUE,
    scopes     text[] NOT NULL,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_mkt_tokens_expiry
    ON marketplace_tokens (expires_at);
