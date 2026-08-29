-- Durable order-creation idempotency.
-- The in-memory DashMap cache dies with the process: a frontend retry after a
-- Render restart/deploy created DUPLICATE orders (double stock reservation,
-- double store-credit deduction). This table makes the claim durable.
CREATE TABLE IF NOT EXISTS public.order_idempotency (
    key           TEXT PRIMARY KEY,
    response_json JSONB NOT NULL DEFAULT 'null'::jsonb,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_order_idempotency_created
    ON public.order_idempotency (created_at);
