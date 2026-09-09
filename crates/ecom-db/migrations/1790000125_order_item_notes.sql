-- Per-item special instructions (FSMS-adjacent kitchen surface).
--
-- Customers annotate individual dishes at checkout ("no onions",
-- "extra spicy"). Carried on the order snapshot, shown on the kitchen
-- board and restated in the confirmation email.

ALTER TABLE public.order_items
    ADD COLUMN IF NOT EXISTS notes TEXT;
