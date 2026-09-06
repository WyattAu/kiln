-- Vendor geocoding for courier run maps.
-- Vendors carry address JSONB without coordinates; the map needs real
-- pins for pickups (locker sites already have lat/lng).
ALTER TABLE public.vendors
    ADD COLUMN IF NOT EXISTS lat DOUBLE PRECISION,
    ADD COLUMN IF NOT EXISTS lng DOUBLE PRECISION;
