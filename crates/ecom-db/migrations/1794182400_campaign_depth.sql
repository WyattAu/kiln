-- Campaign composer depth (M2): audience segments.
--
-- Segments constrain the marketing-consented audience (consent +
-- suppression still always apply):
--   all              - every marketing-consented user (default)
--   customers        - consented users with at least one monetized order
--                      (paid/processing/shipped/delivered)
--   recent_customers - monetized order in the last 30 days

ALTER TABLE email_campaigns ADD COLUMN IF NOT EXISTS segment text
    NOT NULL DEFAULT 'all';

DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'email_campaigns_segment_check'
    ) THEN
        ALTER TABLE email_campaigns ADD CONSTRAINT email_campaigns_segment_check
            CHECK (segment IN ('all', 'customers', 'recent_customers'));
    END IF;
END $$;
