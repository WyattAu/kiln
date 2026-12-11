-- 1790000014_fix_refund_status_and_stream_indexes.sql
--
-- Two schema fixes combined into one idempotent migration:
--
-- (1) refund_status enum drift
--     The code (`refund_repo`, `refunds.rs` route) writes and queries
--     `'approved'` and `'rejected'` refund statuses, but the enum created in
--     1700000000_create_enums.sql only defines `('pending','processing',
--     'completed','failed')`. Production was extended manually; fresh DBs
--     (CI, dev) break on approve/reject because Postgres rejects the literal.
--     Add the two missing values so fresh DBs match prod and the code.
--
-- (2) Stream poll indexes
--     `admin_stream.rs` polls `WHERE (updated_at, id) > ($1, $2)
--     ORDER BY updated_at, id LIMIT 25` every 5s per connected admin client
--     on `orders`, `payments`, and `refunds`, plus a ticker query filtering
--     `refunds.status IN ('pending','approved')`. None of these columns had
--     an index, so every 5s poll was a seq scan. Add the indexes.
--
-- ALTER TYPE ... ADD VALUE cannot run inside a transaction on Postgres < 12
-- and is blocked for enum values in use; IF NOT EXISTS guards re-runs. This
-- repo targets Postgres >= 12 (see 1790000008_add_order_under_review.sql).

ALTER TYPE public.refund_status ADD VALUE IF NOT EXISTS 'approved' AFTER 'processing';
ALTER TYPE public.refund_status ADD VALUE IF NOT EXISTS 'rejected' AFTER 'approved';

-- Backs the admin_stream order/refund diff polls (5s).
CREATE INDEX IF NOT EXISTS idx_orders_updated_at
    ON public.orders (updated_at ASC, id ASC);
CREATE INDEX IF NOT EXISTS idx_payments_updated_at
    ON public.payments (updated_at ASC, id ASC);
CREATE INDEX IF NOT EXISTS idx_refunds_updated_at
    ON public.refunds (updated_at ASC, id ASC);

-- Backs the admin_stream refund diff poll + ticker `status IN (...)` filter.
CREATE INDEX IF NOT EXISTS idx_refunds_status
    ON public.refunds (status);
