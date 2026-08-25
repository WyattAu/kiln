-- Refund quota (store credit): per-account balance + immutable ledger.
--
-- Balances settle in GBP (the platform's settlement currency); customers see
-- the amount converted to their display currency via the existing FX
-- machinery. Credit is applied automatically to a logged-in customer's next
-- order and released back if that order is cancelled or expires unpaid.

CREATE TABLE IF NOT EXISTS public.store_credit_accounts (
    user_id     uuid PRIMARY KEY REFERENCES public.users(id) ON DELETE CASCADE,
    balance     decimal(10,2) NOT NULL DEFAULT 0 CHECK (balance >= 0),
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS public.store_credit_transactions (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id       uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,
    -- Positive = credit issued (refund); negative = redeemed against an order.
    amount        decimal(10,2) NOT NULL,
    balance_after decimal(10,2) NOT NULL,
    reason        text NOT NULL CHECK (reason IN ('refund', 'redemption', 'release', 'adjustment', 'admin_grant')),
    order_id      uuid REFERENCES public.orders(id),
    refund_id     uuid REFERENCES public.refunds(id),
    note          text,
    created_at    timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_store_credit_tx_user
    ON public.store_credit_transactions (user_id, created_at DESC);

ALTER TABLE public.orders
    ADD COLUMN IF NOT EXISTS credit_applied decimal(10,2) NOT NULL DEFAULT 0;
