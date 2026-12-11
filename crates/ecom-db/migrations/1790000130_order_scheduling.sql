-- Scheduled orders (Wave E2: order-ahead + time slots).
--
-- `scheduled_for`: the fire-at time the customer chose (the kitchen
-- should start prep at `scheduled_for - prep_minutes`). NULL = ASAP
-- (existing behaviour, untouched). Scheduled orders flow through the
-- normal paid lifecycle — no new status enum value (ALTER TYPE ...
-- ADD VALUE cannot run inside the sqlx transaction) — kitchen boards
-- and timelines read `scheduled_for` for the "Scheduled" display
-- stage. `scheduled_release_notified_at` marks the releaser worker's
-- release ping (idempotent, exactly-once per order).

ALTER TABLE public.orders
    ADD COLUMN IF NOT EXISTS scheduled_for TIMESTAMPTZ;

ALTER TABLE public.orders
    ADD COLUMN IF NOT EXISTS scheduled_release_notified_at TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_orders_scheduled_release ON public.orders
    (status, scheduled_for)
    WHERE scheduled_for IS NOT NULL
      AND scheduled_release_notified_at IS NULL;
