-- Add locale column to orders table for transactional email i18n.
--
-- Read by workers (payment_poller, abandoned_cart_worker, reorder_reminder)
-- and the create_order HTTP route to render the right translation
-- catalog (see crates/ecom-email/src/i18n/). The frontend passes the
-- customer's locale (from the URL path) at order creation; existing
-- rows default to English.
--
-- The VARCHAR(8) size covers ISO 639-1 codes ("en", "de", "fr") plus
-- future region variants ("en-GB", "pt-BR") without churn.
ALTER TABLE public.orders
    ADD COLUMN IF NOT EXISTS locale varchar(8) NOT NULL DEFAULT 'en';

COMMENT ON COLUMN public.orders.locale IS
    'ISO 639-1 locale code (en, de, fr, ...) used for transactional email rendering. Set by the frontend from the URL locale segment at order creation.';

-- Index for any future per-locale reporting (e.g. revenue by locale).
-- Partial index scoped to non-deleted orders keeps it small.
CREATE INDEX IF NOT EXISTS idx_orders_locale
    ON public.orders (locale)
    WHERE locale <> 'en';

-- Covering index for the `find_reorder_candidates` correlated subquery
-- that pulls each customer's most-recent order locale. Without this, the
-- `ORDER BY o2.created_at DESC LIMIT 1` becomes a sort+seq-scan per
-- candidate once any customer has multiple orders.
CREATE INDEX IF NOT EXISTS idx_orders_email_created_at
    ON public.orders (email, created_at DESC);
