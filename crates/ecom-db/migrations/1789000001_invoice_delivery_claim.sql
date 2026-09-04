-- Lease-backed invoice claim. Prevents concurrent payment handlers from
-- generating and sending the same invoice while allowing retry after a crash.
ALTER TABLE orders
    ADD COLUMN IF NOT EXISTS invoice_claimed_at TIMESTAMPTZ;

-- Invoice number itself: consumed here (partial index) and written by the
-- invoice pipeline; exists on long-lived databases via boot patches but was
-- never created by the chain (see 1749999999 for the prereq rationale).
ALTER TABLE orders
    ADD COLUMN IF NOT EXISTS invoice_number TEXT;

CREATE INDEX IF NOT EXISTS idx_orders_invoice_claimed_at
    ON orders (invoice_claimed_at)
    WHERE invoice_number IS NULL;
