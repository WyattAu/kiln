-- Shipping insurance: opt-in flag + fee snapshot on orders, and a claims
-- ledger for the late-delivery refund/reship guarantee.
--
-- Fee is server-derived from brand.toml `shipping.insurance_cost` and
-- snapshotted here so invoice/receipt math stays stable even if the config
-- price changes later.

ALTER TABLE orders
  ADD COLUMN IF NOT EXISTS insurance_enabled BOOLEAN NOT NULL DEFAULT false,
  ADD COLUMN IF NOT EXISTS insurance_fee    DECIMAL(10,2) NOT NULL DEFAULT 0.00;

CREATE TABLE IF NOT EXISTS shipping_claims (
  id                   UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  order_id             UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
  claim_type           TEXT NOT NULL DEFAULT 'late_delivery',
  status               TEXT NOT NULL DEFAULT 'open',
  requested_remedy     TEXT,
  remedy               TEXT,
  business_days_delayed INTEGER,
  delay_threshold_bd   INTEGER,
  claim_date           TIMESTAMPTZ NOT NULL DEFAULT now(),
  resolved_at          TIMESTAMPTZ,
  resolution_note      TEXT,
  created_by           TEXT,
  created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at           TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_shipping_claims_order ON shipping_claims(order_id);
CREATE INDEX IF NOT EXISTS idx_shipping_claims_status ON shipping_claims(status);
