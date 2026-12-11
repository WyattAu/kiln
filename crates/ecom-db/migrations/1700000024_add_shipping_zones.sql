-- Shipping zones table
CREATE TABLE IF NOT EXISTS public.shipping_zones (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  name TEXT NOT NULL,
  countries JSONB NOT NULL DEFAULT '[]'::jsonb,
  base_rate NUMERIC(10,2) NOT NULL DEFAULT 0,
  per_kg_rate NUMERIC(10,2) NOT NULL DEFAULT 0,
  estimated_days_min INT NOT NULL DEFAULT 1,
  estimated_days_max INT NOT NULL DEFAULT 14,
  is_active BOOLEAN NOT NULL DEFAULT true,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_shipping_zones_countries
  ON public.shipping_zones USING gin (countries);

-- Shipping methods table
CREATE TABLE IF NOT EXISTS public.shipping_methods (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  name TEXT NOT NULL,
  zone_id UUID NOT NULL REFERENCES public.shipping_zones(id) ON DELETE CASCADE,
  carrier TEXT NOT NULL,
  rate_multiplier NUMERIC(5,2) NOT NULL DEFAULT 1.00,
  tracking_url_template TEXT,
  is_active BOOLEAN NOT NULL DEFAULT true,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_shipping_methods_zone
  ON public.shipping_methods (zone_id);

-- Seed UK zone
INSERT INTO public.shipping_zones (id, name, countries, base_rate, per_kg_rate, estimated_days_min, estimated_days_max)
VALUES (
  'a0000000-0000-0000-0000-000000000001',
  'United Kingdom',
  '["GB", "JE", "GG", "IM"]'::jsonb,
  4.99, 0.00, 1, 5
)
ON CONFLICT (id) DO NOTHING;

-- Seed EU zone
INSERT INTO public.shipping_zones (id, name, countries, base_rate, per_kg_rate, estimated_days_min, estimated_days_max)
VALUES (
  'a0000000-0000-0000-0000-000000000002',
  'European Union',
  '["AT","BE","BG","HR","CY","CZ","DK","EE","FI","FR","DE","GR","HU","IE","IT","LV","LT","LU","MT","NL","PL","PT","RO","SK","SI","ES","SE"]'::jsonb,
  9.99, 2.50, 5, 10
)
ON CONFLICT (id) DO NOTHING;

-- Seed US zone
INSERT INTO public.shipping_zones (id, name, countries, base_rate, per_kg_rate, estimated_days_min, estimated_days_max)
VALUES (
  'a0000000-0000-0000-0000-000000000003',
  'United States',
  '["US"]'::jsonb,
  12.99, 3.50, 7, 14
)
ON CONFLICT (id) DO NOTHING;

-- Seed International zone
INSERT INTO public.shipping_zones (id, name, countries, base_rate, per_kg_rate, estimated_days_min, estimated_days_max)
VALUES (
  'a0000000-0000-0000-0000-000000000004',
  'International',
  '["CA","AU","NZ","JP","KR","SG","ZA","BR","MX","IN"]'::jsonb,
  14.99, 4.50, 7, 21
)
ON CONFLICT (id) DO NOTHING;

-- Seed shipping methods for UK
INSERT INTO public.shipping_methods (id, name, zone_id, carrier, rate_multiplier, tracking_url_template)
VALUES
  ('b0000000-0000-0000-0000-000000000001', 'Royal Mail Standard', 'a0000000-0000-0000-0000-000000000001', 'royal_mail', 1.00, 'https://track.royalmail.com/tracking/{tracking}'),
  ('b0000000-0000-0000-0000-000000000002', 'Royal Mail Express', 'a0000000-0000-0000-0000-000000000001', 'royal_mail', 1.60, 'https://track.royalmail.com/tracking/{tracking}'),
  ('b0000000-0000-0000-0000-000000000003', 'Evri Standard', 'a0000000-0000-0000-0000-000000000001', 'evri', 0.80, 'https://track.evri.com/track/{tracking}')
ON CONFLICT (id) DO NOTHING;

-- Seed shipping methods for EU
INSERT INTO public.shipping_methods (id, name, zone_id, carrier, rate_multiplier, tracking_url_template)
VALUES
  ('b0000000-0000-0000-0000-000000000004', 'Royal Mail International Standard', 'a0000000-0000-0000-0000-000000000002', 'royal_mail', 1.00, 'https://track.royalmail.com/tracking/{tracking}'),
  ('b0000000-0000-0000-0000-000000000005', 'Royal Mail International Tracked', 'a0000000-0000-0000-0000-000000000002', 'royal_mail', 1.30, 'https://track.royalmail.com/tracking/{tracking}')
ON CONFLICT (id) DO NOTHING;

-- Seed shipping methods for US
INSERT INTO public.shipping_methods (id, name, zone_id, carrier, rate_multiplier, tracking_url_template)
VALUES
  ('b0000000-0000-0000-0000-000000000006', 'Royal Mail International Tracked', 'a0000000-0000-0000-0000-000000000003', 'royal_mail', 1.00, 'https://track.royalmail.com/tracking/{tracking}'),
  ('b0000000-0000-0000-0000-000000000007', 'DHL Express', 'a0000000-0000-0000-0000-000000000003', 'dhl', 1.50, 'https://www.dhl.com/tracking/{tracking}')
ON CONFLICT (id) DO NOTHING;

-- Seed shipping methods for International
INSERT INTO public.shipping_methods (id, name, zone_id, carrier, rate_multiplier, tracking_url_template)
VALUES
  ('b0000000-0000-0000-0000-000000000008', 'Royal Mail International Standard', 'a0000000-0000-0000-0000-000000000004', 'royal_mail', 1.00, 'https://track.royalmail.com/tracking/{tracking}'),
  ('b0000000-0000-0000-0000-000000000009', 'DHL Express', 'a0000000-0000-0000-0000-000000000004', 'dhl', 1.40, 'https://www.dhl.com/tracking/{tracking}')
ON CONFLICT (id) DO NOTHING;
