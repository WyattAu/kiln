-- Add payment_method column to track which payment flow the user selected
-- at checkout. This persists the choice so the order page can route to the
-- correct payment screen (crypto / GoCardless IBP / GoCardless DD).
ALTER TABLE public.orders
    ADD COLUMN IF NOT EXISTS payment_method text NOT NULL DEFAULT 'crypto';

COMMENT ON COLUMN public.orders.payment_method IS
    'The payment method the customer selected at checkout: crypto | gocardless | gocardless_ibp';
