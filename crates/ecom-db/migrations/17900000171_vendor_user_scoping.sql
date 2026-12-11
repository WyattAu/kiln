-- Phase 1a: identity foundation for the marketplace.
--
-- 1. `users.vendor_id` — optional vendor scoping. NULL = unscoped staff or
--    customer. When set, the user is vendor staff: order/product/menu
--    admin surfaces scope to this vendor server-side.
-- 2. `rider_profiles.status` — courier onboarding lifecycle
--    (pending → approved | suspended). Self-registered riders start
--    `pending` and cannot claim delivery work until approved.

ALTER TABLE public.users
    ADD COLUMN IF NOT EXISTS vendor_id UUID REFERENCES public.vendors(id) ON DELETE SET NULL;

CREATE INDEX IF NOT EXISTS idx_users_vendor_id ON public.users (vendor_id) WHERE vendor_id IS NOT NULL;

ALTER TABLE public.rider_profiles
    ADD COLUMN IF NOT EXISTS status TEXT NOT NULL DEFAULT 'approved';

-- New roles for the marketplace identity model. Values cannot be used in
-- this transaction (PG rule) — brand binaries pick them up on next boot.
ALTER TYPE public.user_role ADD VALUE IF NOT EXISTS 'vendor_staff' AFTER 'customer';
ALTER TYPE public.user_role ADD VALUE IF NOT EXISTS 'rider' AFTER 'vendor_staff';

-- Existing riders stay approved; new self-signups are created 'pending'.
