-- Prevent concurrent subscription workers from creating duplicate cycle numbers.
-- If this fails because historical duplicates exist, clean those records before
-- retrying the migration; silently accepting duplicates would preserve billing risk.
CREATE UNIQUE INDEX IF NOT EXISTS uq_subscription_cycles_subscription_number
    ON subscription_cycles (subscription_id, cycle_number);
