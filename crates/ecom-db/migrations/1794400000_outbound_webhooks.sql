-- Outbound merchant webhooks (G-PLATFORM-01: signed webhook delivery).
--
-- Endpoints register URLs + secrets; events (order.paid, order.refunded)
-- enqueue deliveries; the dispatcher worker POSTs signed payloads with
-- exponential backoff.

CREATE TABLE IF NOT EXISTS merchant_webhook_endpoints (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    url        text NOT NULL,
    secret     text NOT NULL,
    events     text[] NOT NULL DEFAULT '{order.paid,order.refunded}',
    enabled    boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS merchant_webhook_deliveries (
    id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    endpoint_id    uuid NOT NULL REFERENCES merchant_webhook_endpoints(id) ON DELETE CASCADE,
    event_type     text NOT NULL,
    payload        jsonb NOT NULL,
    status         text NOT NULL DEFAULT 'pending'
                   CHECK (status IN ('pending', 'delivered', 'failed')),
    attempts       integer NOT NULL DEFAULT 0,
    next_retry_at  timestamptz NOT NULL DEFAULT now(),
    last_status_code integer,
    last_error     text,
    created_at     timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_mwh_due
    ON merchant_webhook_deliveries (next_retry_at)
    WHERE status = 'pending';
CREATE INDEX IF NOT EXISTS idx_mwh_endpoint_created
    ON merchant_webhook_deliveries (endpoint_id, created_at DESC);
