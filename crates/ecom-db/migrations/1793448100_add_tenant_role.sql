-- KC-1 (tenant-billing design): platform tenants authenticate as users
-- with their own role; billing state lives in the control plane, not here.
ALTER TYPE public.user_role ADD VALUE IF NOT EXISTS 'tenant';
