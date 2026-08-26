-- Pre-order checkout intent: email captured on Step 1 before an order exists.
-- 3 rows per email over time (new session = new row), 1 live row per (session_id, email).
-- Converted rows are kept (converted_at) for 90d retention visibility.
CREATE TABLE IF NOT EXISTS checkout_sessions (
  id                 uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  email              text NOT NULL,
  cart               jsonb NOT NULL DEFAULT '[]'::jsonb,
  locale             text NOT NULL,
  display_currency   text NOT NULL,
  session_id         uuid NOT NULL,
  visitor_id         text,
  ip_address         inet,
  country            text,
  city               text,
  latitude           double precision,
  longitude          double precision,
  referrer           text,
  utm_source         text,
  utm_medium         text,
  utm_campaign       text,
  utm_term           text,
  utm_content        text,
  created_at         timestamptz NOT NULL DEFAULT now(),
  updated_at         timestamptz NOT NULL DEFAULT now(),
  converted_at       timestamptz,
  converted_order_id uuid REFERENCES orders(id) ON DELETE SET NULL
);

CREATE INDEX IF NOT EXISTS idx_checkout_sessions_email ON checkout_sessions (email);
CREATE INDEX IF NOT EXISTS idx_checkout_sessions_session ON checkout_sessions (session_id);
CREATE INDEX IF NOT EXISTS idx_checkout_sessions_updated ON checkout_sessions (updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_checkout_sessions_converted_null ON checkout_sessions (converted_at) WHERE converted_at IS NULL;
