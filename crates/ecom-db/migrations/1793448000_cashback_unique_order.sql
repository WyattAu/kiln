-- One crypto-cashback grant per order, at the schema layer.
--
-- The schema-level enforcement of the exactly-once cashback grant (KP
-- cycle 14, iteration 1 escalation; spec Omni.Cashback §2). The brand
-- hook's per-order advisory lock + COUNT pre-check remain the
-- application layer; this index is the source of truth — a duplicate
-- grant fails with 23505 however the callers interleave.
--
-- Partial: order_id is NULL for non-order credits (refunds, admin
-- grants), which may repeat legitimately.
--
-- Raising/dropping the one-grant-per-order rule is a deliberate
-- migration, not a config flip.
CREATE UNIQUE INDEX IF NOT EXISTS uq_store_credit_cashback_order
    ON store_credit_transactions (order_id)
    WHERE reason = 'crypto_cashback_10pct' AND order_id IS NOT NULL;
