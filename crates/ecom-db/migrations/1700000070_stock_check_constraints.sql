-- Stock system fix: CHECK constraints + data cleanup
--
-- Phase 1 of the stock system refactor (STOCK_SYSTEM_REFACTOR.md).
--
-- 1. Clamp invalid remaining_quantity values before adding constraints
-- 2. Add CHECK constraints to prevent future corruption

-- ── Step 1: Data cleanup ──────────────────────────────────────────

-- Clamp remaining_quantity > quantity back to quantity
UPDATE batches SET remaining_quantity = quantity
WHERE remaining_quantity > quantity;

-- Clamp remaining_quantity < 0 back to 0
UPDATE batches SET remaining_quantity = 0
WHERE remaining_quantity < 0;

-- ── Step 2: CHECK constraints ─────────────────────────────────────

-- Prevent negative remaining stock
ALTER TABLE batches ADD CONSTRAINT chk_batches_remaining_non_negative
    CHECK (remaining_quantity >= 0);

-- Prevent remaining from exceeding total batch quantity
ALTER TABLE batches ADD CONSTRAINT chk_batches_remaining_le_quantity
    CHECK (remaining_quantity <= quantity);
