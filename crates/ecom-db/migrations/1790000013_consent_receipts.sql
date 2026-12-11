-- GDPR/PECR consent evidence: immutable audit trail of every consent
-- grant/withdrawal with policy version and channel context.
CREATE TABLE IF NOT EXISTS public.consent_receipts (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    -- Customer link (nullable for anonymous/cookie-banner consent)
    user_id        UUID REFERENCES public.users(id) ON DELETE SET NULL,
    email          TEXT,
    -- What type of consent (analytics, marketing, cookies_necessary, etc.)
    consent_type   TEXT NOT NULL CHECK (consent_type IN (
                       'analytics', 'marketing', 'cookies_analytics',
                       'cookies_marketing', 'terms', 'research_use', 'age_verification')),
    -- true = granted, false = withdrawn
    granted        BOOLEAN NOT NULL,
    -- Policy document version at time of consent
    policy_version TEXT NOT NULL DEFAULT 'v1',
    -- Context: cookie_banner, checkout, account_settings, email_link
    source         TEXT NOT NULL DEFAULT 'cookie_banner',
    -- Evidence
    ip_truncated   TEXT,
    user_agent     TEXT,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_consent_receipts_email ON public.consent_receipts (email);
CREATE INDEX IF NOT EXISTS idx_consent_receipts_user ON public.consent_receipts (user_id);
CREATE INDEX IF NOT EXISTS idx_consent_receipts_created ON public.consent_receipts (created_at DESC);
