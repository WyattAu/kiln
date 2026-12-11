-- Customers can flag a wire transfer as sent via the "Transfer Complete"
-- button on the wire payment page. NULL = not reported; set once
-- (idempotent) when the customer notifies us. Purely informational — it
-- never changes order status; the admin still confirms the payment after
-- verifying the funds in the bank account.
ALTER TABLE orders ADD COLUMN IF NOT EXISTS wire_payment_reported_at TIMESTAMPTZ NULL;
