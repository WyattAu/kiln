-- Feature overrides table: runtime feature flag overrides managed via admin panel.
-- Each row overrides a FeatureFlags field from brand.toml / compiled defaults.
-- If a feature_key is not present here, its compiled default is used.
CREATE TABLE IF NOT EXISTS public.feature_overrides (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    feature_key text NOT NULL UNIQUE,
    is_enabled boolean NOT NULL,
    updated_by uuid REFERENCES public.users(id),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_feature_overrides_key
    ON public.feature_overrides (feature_key);
