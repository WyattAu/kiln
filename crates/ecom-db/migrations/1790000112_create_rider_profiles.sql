-- Rider profiles linked to auth users.
-- Each rider has a profile that maps their auth session to a dispatch
-- rider_id. The profile is created on first login and contains
-- operational fields needed by dispatch routing and admin management.

CREATE TABLE IF NOT EXISTS rider_profiles (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id       UUID NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
    name          TEXT NOT NULL,
    phone         TEXT,
    vehicle_type  TEXT,
    is_active     BOOLEAN NOT NULL DEFAULT true,
    zone_id       UUID REFERENCES dispatch_zones(id),
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Index for looking up rider profile by auth user.
CREATE INDEX IF NOT EXISTS idx_rider_profiles_user ON rider_profiles (user_id);

-- Index for filtering active riders per zone.
CREATE INDEX IF NOT EXISTS idx_rider_profiles_zone ON rider_profiles (zone_id, is_active);
