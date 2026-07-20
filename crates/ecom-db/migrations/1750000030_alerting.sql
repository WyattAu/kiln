-- Alert rules — configurable thresholds for proactive notifications.
CREATE TABLE IF NOT EXISTS public.alert_rules (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name            text NOT NULL,
    metric          text NOT NULL,           -- 'low_stock', 'high_refund_rate', 'payment_failures', 'order_volume'
    threshold       numeric(12,2) NOT NULL,
    operator        text NOT NULL DEFAULT 'gte', -- 'gte', 'lte', 'eq'
    channel         text NOT NULL DEFAULT 'email', -- 'email', 'webhook', 'both'
    webhook_url     text,
    is_enabled      boolean NOT NULL DEFAULT true,
    created_by      uuid REFERENCES public.users(id),
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);

-- Alert history — log of triggered alerts.
CREATE TABLE IF NOT EXISTS public.alert_history (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    rule_id         uuid NOT NULL REFERENCES public.alert_rules(id) ON DELETE CASCADE,
    rule_name       text NOT NULL,
    metric          text NOT NULL,
    threshold       numeric(12,2) NOT NULL,
    actual_value    numeric(12,2) NOT NULL,
    channel         text NOT NULL,
    status          text NOT NULL DEFAULT 'sent', -- 'sent', 'failed', 'suppressed'
    sent_at         timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_alert_history_rule ON public.alert_history (rule_id);
CREATE INDEX IF NOT EXISTS idx_alert_history_sent ON public.alert_history (sent_at DESC);
CREATE INDEX IF NOT EXISTS idx_alert_rules_metric ON public.alert_rules (metric);
