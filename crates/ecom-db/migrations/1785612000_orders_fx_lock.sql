-- v7 multi-currency: FX rate lock columns on orders.
--
-- The customer's chosen *display* currency is recorded here, along with the
-- 30-minute FX rate lock captured at OrderCreate. The engine always settles
-- in GBP (Fena Open Banking → UK Faster Payments); these columns make the
-- locked rate auditable end-to-end (order → invoice → refund).
ALTER TABLE orders
  ADD COLUMN IF NOT EXISTS display_currency            CHAR(3) NOT NULL DEFAULT 'GBP',
  ADD COLUMN IF NOT EXISTS display_total               NUMERIC(10,2) NOT NULL DEFAULT 0.00,
  ADD COLUMN IF NOT EXISTS fx_rate_locked              NUMERIC(14,6) NOT NULL DEFAULT 1.0,
  ADD COLUMN IF NOT EXISTS fx_rate_locked_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
  ADD COLUMN IF NOT EXISTS fx_rate_source              TEXT NOT NULL DEFAULT 'ecb_14:15+boe_16:00',
  ADD COLUMN IF NOT EXISTS fx_rate_lock_expires_at     TIMESTAMPTZ NOT NULL DEFAULT now() + INTERVAL '30 minutes';

ALTER TABLE orders
  ADD CONSTRAINT display_currency_supported
  CHECK (display_currency IN ('GBP','EUR','USD','SEK'));

CREATE INDEX idx_orders_fx_lock_expires ON orders(fx_rate_lock_expires_at);
