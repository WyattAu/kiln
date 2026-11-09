-- Campaign <-> promo code linkage (M2 retention stack).
--
-- A campaign may carry one promo code: at send time the code is
-- substituted into the subject/body ({{promo_code}} placeholder, or an
-- appended checkout block), and redemptions attribute to the campaign
-- through promo_code_usages (join on promo_code_id).

ALTER TABLE email_campaigns ADD COLUMN IF NOT EXISTS promo_code_id uuid
    REFERENCES promo_codes(id) ON DELETE SET NULL;

CREATE INDEX IF NOT EXISTS idx_email_campaigns_promo
    ON email_campaigns (promo_code_id);
