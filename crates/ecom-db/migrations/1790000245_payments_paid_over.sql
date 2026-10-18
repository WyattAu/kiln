-- The paid-over ledger record (RESEARCH_LOOP cycle 8 iteration 2).
--
-- Cycle 7 iteration 6 made the poller ALERT on overpayments (the BTCPay
-- PaidOver case: the customer sends more than quoted). An alert is
-- ephemeral; this column is the durable record the excess decision
-- (store credit vs manual refund) reads when ops acts on it. Units are
-- the coin's smallest units — exact, and interpretable with the row's
-- own `coin` column. No auto-resolution is wired: that decision is
-- policy-gated (see `Omni.Payment`'s over/underpayment section).
ALTER TABLE public.payments
    ADD COLUMN IF NOT EXISTS paid_over_smallest_units BIGINT;
