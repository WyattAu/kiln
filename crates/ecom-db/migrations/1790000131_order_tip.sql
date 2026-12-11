-- Courier tipping (Wave E3).
--
-- `orders.tip_amount`: customer-chosen tip, collected inside the order
-- total (Stripe intent, wire reference, counter sheet all inherit it).
-- Server-clamped at creation (0 ≤ tip ≤ cap); the client only signals
-- intent, never an amount the server trusts. Tips are NOT commissionable:
-- `commission_context` splits `subtotal`, so 100% of the tip passes
-- through to the courier payout outside the platform split.

ALTER TABLE public.orders
    ADD COLUMN IF NOT EXISTS tip_amount NUMERIC(10,2) NOT NULL DEFAULT 0;
