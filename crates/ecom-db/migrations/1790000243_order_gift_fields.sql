-- Gift layer: opt-in gift wrap + gift message on orders.
-- The message prints on the packing slip (notes channel stays untouched);
-- gift_wrap is the fulfillment flag. Both optional, never priced in v1.
ALTER TABLE public.orders
    ADD COLUMN IF NOT EXISTS gift_wrap boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS gift_message text;

-- Bounded message: matches the checkout input cap (500 chars).
ALTER TABLE public.orders
    ADD CONSTRAINT chk_orders_gift_message_len
    CHECK (gift_message IS NULL OR length(gift_message) <= 500);
