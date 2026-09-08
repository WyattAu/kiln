-- Door assignment for locker dropoffs (receiving screen).
--
-- Orders map to a locker SITE, never a door; the courier chooses the
-- physical compartment at drop time. `door_label` records that choice
-- ("A3", "12", …) so the buyer receiving screen can show exactly which
-- door opens. Nullable: historical stops read as "ask staff".

ALTER TABLE public.delivery_run_stops
    ADD COLUMN IF NOT EXISTS door_label TEXT;
