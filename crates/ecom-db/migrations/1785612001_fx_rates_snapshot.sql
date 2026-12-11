-- v7 multi-currency: daily FX reference-rate snapshot table.
--
-- Populated by the fx_rate_refresh worker (ECB 14:15 CET + BoE 16:00 GMT).
-- GBP is always the base; quote_currency ∈ {EUR, USD, SEK}. The UNIQUE
-- constraint keeps one row per (source, base, quote, as_of) so re-runs
-- upsert instead of duplicating.
CREATE TABLE IF NOT EXISTS fx_rates_snapshot (
  source            TEXT NOT NULL,            -- 'ecb_14:15' | 'boe_16:00' | 'fallback_static'
  base_currency     CHAR(3) NOT NULL,         -- always 'GBP'
  quote_currency    CHAR(3) NOT NULL,         -- 'EUR', 'USD', 'SEK'
  rate              NUMERIC(14,6) NOT NULL,
  as_of             DATE NOT NULL,
  fetched_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
  UNIQUE (source, base_currency, quote_currency, as_of)
);
CREATE INDEX IF NOT EXISTS idx_fx_rates_lookup ON fx_rates_snapshot (quote_currency, as_of DESC);
