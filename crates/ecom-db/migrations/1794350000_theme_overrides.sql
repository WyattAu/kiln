-- Per-merchant theme overrides (G-STORE-01: theme editing without code).
--
-- Singleton row: JSONB patch over the compiled brand.toml theme
-- (partial allowed; palettes must provide all ten steps when present).
-- The admin API validates keys/values; tenant/config merges it over the
-- file theme so storefronts re-theme without a redeploy.

CREATE TABLE IF NOT EXISTS tenant_theme_overrides (
    id         integer PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    theme      jsonb NOT NULL DEFAULT '{}'::jsonb,
    updated_by text,
    updated_at timestamptz NOT NULL DEFAULT now()
);
