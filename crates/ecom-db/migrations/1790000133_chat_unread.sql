-- Chat unread tracking (Wave F4).
--
-- `orders.chat_staff_read_at`: when staff last viewed the chat thread
-- (set by the admin chat GET). Unread for a board = customer messages
-- newer than that timestamp. Customer-side read tracking isn't needed
-- for v1 — the customer page polls the thread directly.

ALTER TABLE public.orders
    ADD COLUMN IF NOT EXISTS chat_staff_read_at TIMESTAMPTZ;
