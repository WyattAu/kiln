-- Replace zone-based shipping with brand.toml flat rates.
-- The shipments table (order fulfillment, tracking) is not affected.
DROP TABLE IF EXISTS public.shipping_methods;
DROP TABLE IF EXISTS public.shipping_zones;
