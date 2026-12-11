-- 1700000081_create_page_views_and_mv_top_products_unique_index.sql
--
-- Two unrelated schema fixes combined into one migration. Both operations are
-- idempotent (IF NOT EXISTS guards) and the existing 1700000012_create_analytics_views.sql
-- already runs first and is unaffected. Pair them so a single operator step
-- restores both signal paths.
--
-- Extension dependency: `gen_random_uuid()` requires `pgcrypto`. The extension
-- has been enabled on this DB by an earlier migration in the 17000xxx chain;
-- if applying this against a fresh DB, run `CREATE EXTENSION pgcrypto;` first.
-- Inadvertent lack of pgcrypto on a fresh-DB replay will surface immediately as
-- `function gen_random_uuid() does not exist`.
--
-- (1) page_views
--     `crates/ecom-db/src/repositories/analytics_repo.rs` SELECTs FROM `page_views`
--     in 5 places (conversion-funnel + cart-funnel + product-funnel + recent-funnel
--     queries). The table was never defined. Without it, every analytics call
--     raises "relation `page_views` does not exist" (42P01). Add the table plus the
--     two indexes those queries need:
--       - `idx_page_views_session` for `COUNT(DISTINCT session_id)` path
--       - `idx_page_views_type_created` for the `WHERE page_type = ... AND created_at > ...` path
--     `mv_revenue_daily` does NOT depend on `page_views` (it's orders-derived) so
--     restoring this table does not require a matview refresh to succeed.
--
-- (2) mv_top_products unique index
--     `crates/ecom-db/src/repositories/analytics_repo.rs::refresh_top_products_view`
--     issues `REFRESH MATERIALIZED VIEW CONCURRENTLY mv_top_products`. Postgres
--     raises "cannot refresh materialized view `public.mv_top_products` concurrently"
--     (55000) because the view has no UNIQUE INDEX. `mv_revenue_daily` already
--     has `idx_mv_revenue_daily_date` (created by 1700000012_create_analytics_views.sql);
--     `mv_top_products` was missed. Add a unique index on the natural key.
--     Index name follows the existing `idx_mv_revenue_daily_date` precedent; we
--     deliberately avoid `_pk` because materialized views do not have primary keys.

-- (1) page_views ---------------------------------------------------------------

CREATE TABLE IF NOT EXISTS public.page_views (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    session_id  uuid        NOT NULL,
    page_type   text        NOT NULL,            -- 'product' | 'cart' | 'checkout' | 'order'
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_page_views_session
    ON public.page_views (session_id);

-- Backs the two filtered queries at analytics_repo.rs:81/85/292/297
-- (`WHERE page_type = '...' AND created_at > ...`).
CREATE INDEX IF NOT EXISTS idx_page_views_type_created
    ON public.page_views (page_type, created_at DESC);

-- Backs the unfiltered query at analytics_repo.rs:172
-- (`WHERE created_at > NOW() - INTERVAL '30 minutes'`). The two-column
-- index above is useless for this query because it leads with `page_type`
-- and doesn't help a predicate that doesn't reference it. Without this
-- index the query reverts to a seq scan.
CREATE INDEX IF NOT EXISTS idx_page_views_created
    ON public.page_views (created_at DESC);

-- (2) mv_top_products unique index --------------------------------------------

-- 1700000012_create_analytics_views.sql only created the matview; it did not
-- create a UNIQUE INDEX, so the cron `REFRESH ... CONCURRENTLY` would always
-- fail at runtime. The natural key `(product_name, variant_name)` is unique by
-- definition because the source aggregates GROUP BY exactly those two columns.

CREATE UNIQUE INDEX IF NOT EXISTS idx_mv_top_products_unique
    ON public.mv_top_products (product_name, variant_name);
