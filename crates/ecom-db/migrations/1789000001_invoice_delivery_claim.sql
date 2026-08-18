-- Lease-backed invoice claim. Prevents concurrent payment handlers from
-- generating and sending the same invoice while allowing retry after a crash.
ALTER TABLE orders
    ADD COLUMN IF NOT EXISTS invoice_claimed_at TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_orders_invoice_claimed_at
    ON orders (invoice_claimed_at)
    WHERE invoice_number IS NULL;
