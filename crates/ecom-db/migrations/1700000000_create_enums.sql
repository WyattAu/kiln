-- Create custom enum types idempotently.
-- PG does not support CREATE TYPE IF NOT EXISTS, so we use a DO block.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_type WHERE typname = 'user_role' AND typnamespace = 'public'::regnamespace) THEN
        CREATE TYPE public.user_role AS ENUM ('admin', 'manager', 'viewer');
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_type WHERE typname = 'order_status' AND typnamespace = 'public'::regnamespace) THEN
        CREATE TYPE public.order_status AS ENUM ('pending_payment', 'paid', 'processing', 'shipped', 'delivered', 'cancelled', 'refunded');
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_type WHERE typname = 'payment_status' AND typnamespace = 'public'::regnamespace) THEN
        CREATE TYPE public.payment_status AS ENUM ('pending', 'confirming', 'completed', 'failed', 'expired', 'refunded');
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_type WHERE typname = 'crypto_coin' AND typnamespace = 'public'::regnamespace) THEN
        CREATE TYPE public.crypto_coin AS ENUM ('btc', 'eth', 'usdt', 'usdc', 'lbtc', 'lusdt');
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_type WHERE typname = 'batch_status' AND typnamespace = 'public'::regnamespace) THEN
        CREATE TYPE public.batch_status AS ENUM ('active', 'expired', 'recalled');
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_type WHERE typname = 'carrier' AND typnamespace = 'public'::regnamespace) THEN
        CREATE TYPE public.carrier AS ENUM ('royal_mail', 'evri');
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_type WHERE typname = 'shipment_status' AND typnamespace = 'public'::regnamespace) THEN
        CREATE TYPE public.shipment_status AS ENUM ('pending', 'label_created', 'in_transit', 'out_for_delivery', 'delivered', 'failed', 'returned');
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_type WHERE typname = 'refund_status' AND typnamespace = 'public'::regnamespace) THEN
        CREATE TYPE public.refund_status AS ENUM ('pending', 'processing', 'completed', 'failed');
    END IF;
END
$$;
