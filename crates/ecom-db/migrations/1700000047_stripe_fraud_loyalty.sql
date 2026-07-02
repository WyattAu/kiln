-- Stripe payment tracking table.
-- Stores Stripe PaymentIntents linked to orders, mirroring the pattern
-- used by gocardless_payments and the crypto payments table.
CREATE TABLE IF NOT EXISTS public.stripe_payments (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
    payment_intent_id text NOT NULL UNIQUE,
    client_secret text NOT NULL,
    amount bigint NOT NULL,          -- amount in pence (Stripe's smallest unit)
    currency text NOT NULL DEFAULT 'gbp',
    status text NOT NULL DEFAULT 'requires_payment_method',
    -- Stripe payment method details (populated after confirmation)
    payment_method_id text,
    card_brand text,                 -- visa, mastercard, amex
    card_last4 text,
    -- Receipt
    receipt_url text,
    -- Timestamps
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    confirmed_at timestamptz
);

CREATE INDEX IF NOT EXISTS idx_stripe_payments_order
    ON public.stripe_payments (order_id);
CREATE INDEX IF NOT EXISTS idx_stripe_payments_intent
    ON public.stripe_payments (payment_intent_id);
CREATE INDEX IF NOT EXISTS idx_stripe_payments_status
    ON public.stripe_payments (status);

-- Fraud score tracking table.
-- One row per order, created at order placement time.
CREATE TABLE IF NOT EXISTS public.fraud_scores (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL UNIQUE REFERENCES public.orders(id) ON DELETE CASCADE,
    risk_score integer NOT NULL DEFAULT 0,
    risk_level text NOT NULL DEFAULT 'low',  -- low | medium | high
    triggered_rules jsonb NOT NULL DEFAULT '[]'::jsonb,
    -- Review workflow
    reviewed_by uuid REFERENCES public.users(id),
    reviewed_at timestamptz,
    review_decision text,  -- approved | rejected | NULL (pending)
    review_notes text,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_fraud_scores_level
    ON public.fraud_scores (risk_level)
    WHERE review_decision IS NULL;

-- Loyalty accounts table.
-- One row per user. Points balance is the sum of all transactions.
CREATE TABLE IF NOT EXISTS public.loyalty_accounts (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL UNIQUE REFERENCES public.users(id) ON DELETE CASCADE,
    points_balance integer NOT NULL DEFAULT 0,
    lifetime_points integer NOT NULL DEFAULT 0,
    tier text NOT NULL DEFAULT 'bronze',  -- bronze | silver | gold | platinum
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- Loyalty transaction ledger.
-- Every point award or redemption creates a row here.
CREATE TABLE IF NOT EXISTS public.loyalty_transactions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    account_id uuid NOT NULL REFERENCES public.loyalty_accounts(id) ON DELETE CASCADE,
    order_id uuid REFERENCES public.orders(id) ON DELETE SET NULL,
    points integer NOT NULL,  -- positive = earn, negative = redeem
    reason text NOT NULL,     -- order_complete | redemption | adjustment | expiry
    balance_after integer NOT NULL,
    expires_at timestamptz,   -- NULL for redemptions/adjustments
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_loyalty_tx_account
    ON public.loyalty_transactions (account_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_loyalty_tx_order
    ON public.loyalty_transactions (order_id);
CREATE INDEX IF NOT EXISTS idx_loyalty_tx_expiry
    ON public.loyalty_transactions (expires_at)
    WHERE expires_at IS NOT NULL;
