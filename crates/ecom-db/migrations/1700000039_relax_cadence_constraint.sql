-- Relax the cadence_days constraint to allow any value >= 7
-- (was: CHECK (cadence_days IN (30, 60, 90)) — too restrictive for flexible subscriptions)
ALTER TABLE subscriptions DROP CONSTRAINT IF EXISTS subscriptions_cadence_days_check;
ALTER TABLE subscriptions ADD CONSTRAINT subscriptions_cadence_days_check 
    CHECK (cadence_days >= 7 AND cadence_days <= 365);
