-- Activity feed — tracks all changes for real-time collaboration and audit.
CREATE TABLE IF NOT EXISTS public.activity_feed (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id         uuid REFERENCES public.users(id),
    user_name       text NOT NULL,
    action          text NOT NULL,           -- 'created', 'updated', 'deleted', 'status_changed'
    entity_type     text NOT NULL,           -- 'order', 'product', 'batch', 'customer', 'blog', 'workflow', 'alert'
    entity_id       uuid,
    entity_name     text,                    -- human-readable name (e.g., order number, product name)
    changes         jsonb,                   -- {field: {old: "...", new: "..."}}
    ip_address      text,
    created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_activity_feed_user ON public.activity_feed (user_id);
CREATE INDEX IF NOT EXISTS idx_activity_feed_entity ON public.activity_feed (entity_type, entity_id);
CREATE INDEX IF NOT EXISTS idx_activity_feed_created ON public.activity_feed (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_activity_feed_action ON public.activity_feed (action);
