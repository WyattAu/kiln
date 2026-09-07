-- Real-bug repairs surfaced by the SQL parse gate (see
-- docs/SUPABASE_42702_EGRESS_ANALYSIS.md): SQL in gdpr_repo/subscription_repo/
-- identity_links referenced objects that no schema path ever created.
-- Everything here is idempotent and safe to run on production.

-- 1) subscription_repo UPDATEs set `updated_at` on a table that never had
--    the column: every subscription mutation has been failing with 42703.
ALTER TABLE public.subscriptions
    ADD COLUMN IF NOT EXISTS updated_at TIMESTAMPTZ NOT NULL DEFAULT now();

-- 2) identity_links ON CONFLICT (visitor_id, customer_id) had no matching
--    unique constraint: identity stitching on login/checkout has been
--    failing with 42P10. Backfill-safe: duplicates are collapsed first
--    (keeping the most recently confirmed row per pair).
DELETE FROM public.analytics_identity_links a
    USING public.analytics_identity_links b
    WHERE a.customer_id IS NOT NULL
      AND b.customer_id IS NOT NULL
      AND a.visitor_id = b.visitor_id
      AND a.customer_id = b.customer_id
      AND (a.last_confirmed_at, a.id) < (b.last_confirmed_at, b.id);

CREATE UNIQUE INDEX IF NOT EXISTS uq_analytics_identity_visitor_customer
    ON public.analytics_identity_links (visitor_id, customer_id);

-- Same guarantee for the email-identity path (ON CONFLICT DO NOTHING is
-- safe without an index, but stitching never deduped without one).
DELETE FROM public.analytics_identity_links a
    USING public.analytics_identity_links b
    WHERE a.email_key IS NOT NULL
      AND b.email_key IS NOT NULL
      AND a.visitor_id = b.visitor_id
      AND a.email_key = b.email_key
      AND (a.last_confirmed_at, a.id) < (b.last_confirmed_at, b.id);

CREATE UNIQUE INDEX IF NOT EXISTS uq_analytics_identity_visitor_email
    ON public.analytics_identity_links (visitor_id, email_key);

-- 3) auth_sessions: the GDPR export previously selected ip_address/
--    last_used_at, which never existed (real columns: ip, revoked_at).
--    Fixed in code (gdpr_repo) rather than renaming here: auth_repo's
--    session SQL selects `ip` and is the login-critical path — renaming
--    the column under it risks auth for a cosmetic convention gain.
--    gdpr_repo now selects the real columns (`ip AS ip_address` in the
--    export JSON for the documented convention).
