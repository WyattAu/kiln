-- Rider dispatch checkout (Wave M2).
--
-- dispatch_zones.delivery_fee: per-zone last-mile fee charged at
-- checkout when the delivery address falls inside the zone polygon
-- (PostGIS ST_Contains against the postcodes.io geocode).
--
-- orders.delivery_address: the customer's delivery address snapshot
-- (dispatch + vendor_delivery forms) — same freeze-at-order-time
-- discipline as shipping_address, kept separate so the legacy
-- shipment path is untouched.

ALTER TABLE public.dispatch_zones
    ADD COLUMN IF NOT EXISTS delivery_fee NUMERIC(10,2) NOT NULL DEFAULT 2.50;

ALTER TABLE public.orders
    ADD COLUMN IF NOT EXISTS delivery_address JSONB;
