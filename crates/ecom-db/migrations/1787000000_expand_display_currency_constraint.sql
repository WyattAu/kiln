-- Expand the display-currency CHECK constraint to all seven fiat display
-- currencies (GBP, EUR, USD, SEK, DKK, NOK, PLN).
--
-- The fx_rate_refresh worker now fetches daily ECB reference rates for all
-- seven, so DKK/NOK/PLN orders get the same 30-minute FX lock as the
-- original four. Postgres CHECK constraints can't be altered in place —
-- drop and re-create with the expanded list.
ALTER TABLE orders
  DROP CONSTRAINT display_currency_supported;

ALTER TABLE orders
  ADD CONSTRAINT display_currency_supported
  CHECK (display_currency IN ('GBP','EUR','USD','SEK','DKK','NOK','PLN'));
