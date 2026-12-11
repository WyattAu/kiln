-- Allow the crypto-cashback ledger reason used by the payment pipeline.
-- The 10% crypto cashback (engine >= v1.54.16) records
-- 'crypto_cashback_10pct' in store_credit_transactions.reason; widen the
-- existing CHECK instead of reusing an unrelated reason value.
ALTER TABLE public.store_credit_transactions DROP CONSTRAINT IF EXISTS store_credit_transactions_reason_check;

ALTER TABLE public.store_credit_transactions ADD CONSTRAINT store_credit_transactions_reason_check
    CHECK (reason IN ('refund', 'redemption', 'release', 'adjustment', 'admin_grant', 'creator_earning', 'crypto_cashback_10pct'));
