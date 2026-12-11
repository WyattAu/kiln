-- Add 'customer' to user_role enum for registration
ALTER TYPE public.user_role ADD VALUE IF NOT EXISTS 'customer' AFTER 'viewer';
