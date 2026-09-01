-- Admin terminal stream (SSE) diff-poll + ticker indexes.
--
-- The stream diffs orders/payments/refunds on (updated_at, id) and
-- alert_history on (sent_at, id) every 5s per connected admin, with a
-- 15s ticker that SUMs today's revenue by status. Without a composite
-- index each poll seq-scans the whole table. Idempotent; safe to
-- backfill on a live database.

CREATE INDEX IF NOT EXISTS idx_orders_updated_at_id
    ON public.orders (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_orders_status_updated_at
    ON public.orders (status, updated_at);
CREATE INDEX IF NOT EXISTS idx_payments_updated_at_id
    ON public.payments (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_refunds_updated_at_id
    ON public.refunds (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_alert_history_sent_at_id
    ON public.alert_history (sent_at, id);