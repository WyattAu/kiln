-- Workflow rules — configurable automation triggers and actions.
CREATE TABLE IF NOT EXISTS public.workflow_rules (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name            text NOT NULL,
    description     text,
    trigger_event   text NOT NULL,           -- 'order_created', 'payment_received', 'stock_low', 'subscription_renewed'
    conditions      jsonb NOT NULL DEFAULT '{}', -- {min_amount: 50, status: "pending", ...}
    actions         jsonb NOT NULL,          -- [{type: "send_email", template: "order_confirmation"}, {type: "update_status", status: "processing"}]
    is_enabled      boolean NOT NULL DEFAULT true,
    created_by      uuid REFERENCES public.users(id),
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);

-- Workflow execution log.
CREATE TABLE IF NOT EXISTS public.workflow_executions (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    rule_id         uuid NOT NULL REFERENCES public.workflow_rules(id) ON DELETE CASCADE,
    rule_name       text NOT NULL,
    trigger_event   text NOT NULL,
    entity_type     text,                   -- 'order', 'payment', 'stock', 'subscription'
    entity_id       uuid,
    actions_executed integer NOT NULL DEFAULT 0,
    actions_failed   integer NOT NULL DEFAULT 0,
    status          text NOT NULL DEFAULT 'success', -- 'success', 'partial', 'failed'
    error_message   text,
    executed_at     timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_workflow_rules_trigger ON public.workflow_rules (trigger_event);
CREATE INDEX IF NOT EXISTS idx_workflow_executions_rule ON public.workflow_executions (rule_id);
CREATE INDEX IF NOT EXISTS idx_workflow_executions_executed ON public.workflow_executions (executed_at DESC);
