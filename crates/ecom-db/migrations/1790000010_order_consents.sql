-- Server-side consent capture at order creation (GDPR/PECR evidence).
-- age/research/terms are REQUIRED (validated in orders.rs); ads is opt-in
-- and gates CAPI conversion uploads (Meta/TikTok/Google).
ALTER TABLE orders ADD COLUMN IF NOT EXISTS consent_age boolean NOT NULL DEFAULT false;
ALTER TABLE orders ADD COLUMN IF NOT EXISTS consent_research boolean NOT NULL DEFAULT false;
ALTER TABLE orders ADD COLUMN IF NOT EXISTS consent_terms boolean NOT NULL DEFAULT false;
ALTER TABLE orders ADD COLUMN IF NOT EXISTS consent_ads boolean NOT NULL DEFAULT false;
