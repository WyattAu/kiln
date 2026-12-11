-- Prevent concurrent subscription workers from creating duplicate cycle numbers.
-- Historical duplicates (created before distributed locking existed) would make
-- the unique index fail and crash startup on deploy. Deduplicate first:
-- keep the row most likely to be authoritative — one with an order linked,
-- preferring paid cycles, then the earliest-linked by id.
DELETE FROM subscription_cycles a
    USING subscription_cycles b
    WHERE a.subscription_id = b.subscription_id
      AND a.cycle_number = b.cycle_number
      AND a.id <> b.id
      AND (
            -- b wins if it has an order and a does not
            (b.order_id IS NOT NULL AND a.order_id IS NULL)
            -- both have orders: b wins if paid and a not paid
            OR (b.order_id IS NOT NULL AND a.order_id IS NOT NULL
                AND b.paid_at IS NOT NULL AND a.paid_at IS NULL)
            -- same authority: b wins deterministically by id
            OR ( (b.order_id IS NULL) = (a.order_id IS NULL)
                 AND (b.paid_at IS NULL) = (a.paid_at IS NULL)
                 AND b.id < a.id )
          );

CREATE UNIQUE INDEX IF NOT EXISTS uq_subscription_cycles_subscription_number
    ON subscription_cycles (subscription_id, cycle_number);
