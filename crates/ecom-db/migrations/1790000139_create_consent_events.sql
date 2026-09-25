-- Consent events recorded by the cookie-consent banner (POST /api/v1/analytics/consent).
-- Idempotent: the table already exists in production (created ad-hoc); this repo-izes it.
CREATE TABLE IF NOT EXISTS consent_events (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    choice     TEXT NOT NULL,
    analytics  BOOLEAN NOT NULL DEFAULT FALSE,
    marketing  BOOLEAN NOT NULL DEFAULT FALSE,
    functional BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT date_trunc('hour', now())
);

CREATE INDEX IF NOT EXISTS idx_consent_events_created ON consent_events (created_at DESC);
