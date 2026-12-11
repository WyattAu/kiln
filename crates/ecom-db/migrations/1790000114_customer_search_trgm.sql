-- Admin customer search indexes.
--
-- `customer_repo::list` filters with leading-wildcard ILIKE over
-- users(email, first_name, last_name). Without trigram support those
-- are sequential scans; on the admin customers page (debounced search
-- + sort churn) they pile up pool pressure and surface as 503s.
-- pg_trgm itself is enabled by 1700000020_add_full_text_search.
--
-- All statements idempotent (IF NOT EXISTS) so the migration is safe
-- to re-apply.

CREATE INDEX IF NOT EXISTS idx_users_email_trgm
    ON users USING gin (email gin_trgm_ops);
CREATE INDEX IF NOT EXISTS idx_users_first_name_trgm
    ON users USING gin (first_name gin_trgm_ops);
CREATE INDEX IF NOT EXISTS idx_users_last_name_trgm
    ON users USING gin (last_name gin_trgm_ops);
