-- Vendor self-delivery (Wave M3).
--
-- Vendors who run their own drivers can offer address delivery
-- without platform dispatch: `vendor_delivers` toggles the option,
-- `vendor_delivery_fee` prices it, `vendor_delivery_radius_km` bounds
-- it (haversine from the vendor pin to the geocoded postcode).

ALTER TABLE public.vendors
    ADD COLUMN IF NOT EXISTS vendor_delivers BOOLEAN NOT NULL DEFAULT false;

ALTER TABLE public.vendors
    ADD COLUMN IF NOT EXISTS vendor_delivery_fee NUMERIC(10,2) NOT NULL DEFAULT 2.50;

ALTER TABLE public.vendors
    ADD COLUMN IF NOT EXISTS vendor_delivery_radius_km DOUBLE PRECISION NOT NULL DEFAULT 5.0;
