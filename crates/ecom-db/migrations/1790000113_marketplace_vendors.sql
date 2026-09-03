-- Marketplace vendors: multi-restaurant support (Option A of the pilot plan).
--
-- Vendors are first-class tenants on one shared deployment: one marketplace
-- database, one API, one deploy. `products.vendor_id` is NULLABLE — products
-- without a vendor are first-party (operator-owned, visible everywhere),
-- matching `VendorProduct` semantics in the `ops-vendor` crate.
--
-- Dietary flags + allergens live on `product_variants` (a variant is the
-- purchasable unit the GUI carts; flags vary between sizes/recipes).
-- Natasha's Law angle: dishes without allergen data render "ask in store",
-- so these columns are nullable rather than defaulted-meaningful.

CREATE TABLE IF NOT EXISTS vendors (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  name TEXT NOT NULL,
  slug TEXT NOT NULL UNIQUE,
  logo_url TEXT,
  hero_image_url TEXT,
  address JSONB NOT NULL DEFAULT '{}'::jsonb,
  hours JSONB NOT NULL DEFAULT '[]'::jsonb,
  phone TEXT,
  prep_minutes INTEGER NOT NULL DEFAULT 15,
  status TEXT NOT NULL DEFAULT 'onboarding',
  commission_percent NUMERIC(5, 2) NOT NULL DEFAULT 0 CHECK (commission_percent >= 0 AND commission_percent <= 100),
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_vendors_slug ON vendors(slug);
CREATE INDEX IF NOT EXISTS idx_vendors_status ON vendors(status);

ALTER TABLE products ADD COLUMN IF NOT EXISTS vendor_id UUID REFERENCES vendors(id) ON DELETE SET NULL;
CREATE INDEX IF NOT EXISTS idx_products_vendor ON products(vendor_id);

ALTER TABLE product_variants ADD COLUMN IF NOT EXISTS is_vegetarian BOOLEAN;
ALTER TABLE product_variants ADD COLUMN IF NOT EXISTS is_vegan BOOLEAN;
ALTER TABLE product_variants ADD COLUMN IF NOT EXISTS is_halal BOOLEAN;
ALTER TABLE product_variants ADD COLUMN IF NOT EXISTS is_gluten_free BOOLEAN;
ALTER TABLE product_variants ADD COLUMN IF NOT EXISTS allergens TEXT[] NOT NULL DEFAULT '{}';

-- Vendor-scoped orders: derived at creation from the items (single-vendor
-- enforced server-side). NULL = legacy / operator-direct orders.
ALTER TABLE orders ADD COLUMN IF NOT EXISTS vendor_id UUID REFERENCES vendors(id) ON DELETE SET NULL;
CREATE INDEX IF NOT EXISTS idx_orders_vendor ON orders(vendor_id);

-- Commission ledger: one row per settled order, computed with the
-- `ops-vendor` split math at payment success time. `status` starts
-- 'pending'; pay-outs stay manual for the pilot.
CREATE TABLE IF NOT EXISTS vendor_commission_entries (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
  vendor_id UUID NOT NULL REFERENCES vendors(id) ON DELETE CASCADE,
  subtotal NUMERIC(12, 2) NOT NULL,
  commission_percent NUMERIC(5, 2) NOT NULL,
  commission_amount NUMERIC(12, 2) NOT NULL,
  vendor_amount NUMERIC(12, 2) NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending',
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_vendor_commission_order ON vendor_commission_entries(order_id);
CREATE INDEX IF NOT EXISTS idx_vendor_commission_vendor ON vendor_commission_entries(vendor_id);
