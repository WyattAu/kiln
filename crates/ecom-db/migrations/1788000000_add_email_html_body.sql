-- Store the exact rendered HTML for admin email previews.
-- Nullable so existing email-log rows remain valid and can use the Resend fallback.
ALTER TABLE public.email_log
    ADD COLUMN IF NOT EXISTS html_body TEXT;
