-- Food-ops menu operations: daypart availability, prep-time quotes,
-- and 86'ing (sold-out) per variant (HB-0 menu model).
--
-- Commerce brands never read this table: the engine routes are gated on
-- BrandConfig features.food_ops, and the patch DDL is idempotent so
-- only food binaries that invoke it carry the table at all.
CREATE TABLE IF NOT EXISTS public.menu_item_ops (
    variant_id    uuid PRIMARY KEY REFERENCES public.product_variants(id) ON DELETE CASCADE,
    -- Prep time for this item (minutes); feeds checkout prep quotes.
    prep_minutes  integer NOT NULL DEFAULT 15 CHECK (prep_minutes BETWEEN 0 AND 240),
    -- 86'ing: temporarily unavailable. `sold_out_at`/`sold_out_until`
    -- implement auto-revival (e.g. "sold out until tomorrow's prep").
    sold_out      boolean NOT NULL DEFAULT false,
    sold_out_at   timestamptz,
    sold_out_until timestamptz,
    -- Daypart window (local venue time, HH:MM). NULL start/end = always
    -- available. `days` = ISO weekday numbers (1=Mon..7=Sun); empty/NULL
    -- = every day.
    daypart_start time,
    daypart_end   time,
    days          integer[] NOT NULL DEFAULT '{}',
    updated_at    timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_menu_item_ops_sold_out
    ON public.menu_item_ops (sold_out) WHERE sold_out;
