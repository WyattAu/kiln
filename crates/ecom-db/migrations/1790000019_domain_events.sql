-- Transactional domain-event outbox.
--
-- Domain events (order.paid, stock.depleted, courier.moved…) are written
-- in the SAME transaction as the state change they describe, then
-- relayed asynchronously to the realtime hub / Redis Streams by the
-- event publisher worker. This is the classic outbox pattern: the event
-- cannot be lost if the process dies between commit and fan-out, and
-- consumers get at-least-once delivery without 2PC.
CREATE TABLE IF NOT EXISTS public.domain_events (
    id            UUID PRIMARY KEY,
    topic         TEXT NOT NULL,
    kind          TEXT NOT NULL,
    payload       JSONB NOT NULL DEFAULT 'null'::jsonb,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    published_at  TIMESTAMPTZ
);

-- Partial index: the publisher only ever scans unpublished rows.
CREATE INDEX IF NOT EXISTS idx_domain_events_unpublished
    ON public.domain_events (created_at)
    WHERE published_at IS NULL;
