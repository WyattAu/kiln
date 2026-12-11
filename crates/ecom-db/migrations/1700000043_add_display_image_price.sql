-- Add display_image and display_price columns to products.
-- These are automatically computed by the backend from variant data:
--   display_image = image of the variant with the highest mass
--   display_price = price of the variant with the lowest mass
-- Used on product cards (catalog, homepage) to show "from £X" pricing
-- with the most representative image.

ALTER TABLE products ADD COLUMN IF NOT EXISTS display_image TEXT;
ALTER TABLE products ADD COLUMN IF NOT EXISTS display_price DECIMAL(10, 2);
