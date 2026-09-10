-- Per-order customer ↔ vendor chat (see docs/CHAT_DESIGN.md).
--
-- Window: opens at `paid`, closes 24h after collection (read-only
-- after). Moderation: length-capped text only; admin soft-hide.

CREATE TABLE IF NOT EXISTS public.order_chat_messages (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id UUID NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
    sender_role TEXT NOT NULL CHECK (sender_role IN ('customer', 'vendor', 'admin')),
    sender_user_id UUID REFERENCES public.users(id) ON DELETE SET NULL,
    body TEXT NOT NULL CHECK (char_length(body) BETWEEN 1 AND 2000),
    hidden BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_chat_order_created
    ON public.order_chat_messages (order_id, created_at DESC);
