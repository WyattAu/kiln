-- Webhook event ledger (RESEARCH_LOOP cycle 2, iteration 3): the durable
-- receipt for every inbound provider event. Providers deliver
-- at-least-once; this table's unique constraint makes replays safe
-- no-ops (acknowledge without touching state) and makes the EFFECTS
-- exactly-once, per Omni.Webhook in the spec.
CREATE TABLE IF NOT EXISTS public.webhook_events (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    source text NOT NULL,
    event_id text NOT NULL,
    payload jsonb,
    received_at timestamptz NOT NULL DEFAULT now(),
    processed_at timestamptz,
    CONSTRAINT uq_webhook_events_source_event UNIQUE (source, event_id)
);

CREATE INDEX IF NOT EXISTS idx_webhook_events_source_received
    ON public.webhook_events (source, received_at);
