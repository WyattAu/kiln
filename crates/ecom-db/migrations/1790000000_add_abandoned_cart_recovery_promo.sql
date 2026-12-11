-- Abandoned-cart recovery promo: attach one single-use promo code per order.
--
-- The abandoned-cart worker mints a random code (15% off, 14-day
-- validity) and stores its id here so re-runs reuse the same code instead of
-- minting duplicates (crash between mint and send, send failure retried next
-- cycle, etc.). Redemption (POST /orders/{token}/redeem-promo) requires the
-- entered code to match the promo attached to this order, which makes the
-- whole flow idempotent and order-scoped.
--
-- ON DELETE SET NULL: an admin deleting a promo row (soft-delete is the
-- normal path, but hard deletes are possible via the repo) must never block
-- order history queries.
ALTER TABLE orders
    ADD COLUMN IF NOT EXISTS abandoned_cart_promo_code_id uuid
        REFERENCES promo_codes (id) ON DELETE SET NULL;

-- Support the worker's per-order lookup and the redeem guard's join.
CREATE INDEX IF NOT EXISTS idx_orders_abandoned_cart_promo
    ON orders (abandoned_cart_promo_code_id);
