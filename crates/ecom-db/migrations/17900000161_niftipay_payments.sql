-- NiftiPay card-to-crypto payment rows.
-- One row per hosted-checkout attempt; mirrors `fena_payments` semantics:
-- newest row per order is authoritative, older rows become `superseded`.
CREATE TABLE IF NOT EXISTS niftipay_payments (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    niftipay_order_id TEXT NOT NULL,
    reference TEXT NOT NULL,
    fiat_amount NUMERIC(10,2) NOT NULL,
    fiat_currency CHAR(3) NOT NULL DEFAULT 'GBP',
    network TEXT NOT NULL DEFAULT 'ETH',
    asset TEXT NOT NULL DEFAULT 'USDT',
    status TEXT NOT NULL DEFAULT 'pending',
    checkout_url TEXT NOT NULL,
    paid_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_niftipay_payments_order ON niftipay_payments(order_id);
CREATE INDEX IF NOT EXISTS idx_niftipay_payments_niftipay_id ON niftipay_payments(niftipay_order_id);
CREATE INDEX IF NOT EXISTS idx_niftipay_payments_reference ON niftipay_payments(reference);
