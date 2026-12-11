-- Behavioral analytics — baseline mirror of binary/src/analytics.rs ensure_schema()
--
-- THE BINARY IS THE SOLE SOURCE OF TRUTH for this schema: the binary's
-- `ensure_schema()` runs at every startup and creates the table, indexes, and
-- admin views idempotently (CREATE ... IF NOT EXISTS / CREATE OR REPLACE). It
-- owns retention too (90-day purge worker). This migration exists only as a
-- one-time baseline for migrations-based provisioning and MUST mirror that DDL
-- exactly — regenerate it from `ensure_schema()` if the binary schema changes;
-- never add columns or constraints here that the binary does not create.
--
-- No consent/customer_id/page_type columns, no RLS: the binary shape is
-- BIGINT identity + JSONB properties (page_type lives in properties), and
-- ingest goes through the service-role pool, not PostgREST.

create table if not exists analytics_events (
  id          bigint generated always as identity primary key,
  event_id    uuid not null unique,               -- exactly-once dedupe (client-generated v4)
  session_id  uuid not null,                      -- per-tab session (client sessionStorage)
  visitor_id  text not null,                      -- random v4, first-party cookie/localStorage
  ts          timestamptz not null default now(),
  type        text not null,
  properties  jsonb not null default '{}'::jsonb,
  country     text,                              -- from CF-IPCountry, not raw IP
  city        text,                              -- GeoIP city name (en), server-assigned
  latitude    double precision,                  -- GeoIP city latitude, server-assigned
  longitude   double precision                   -- GeoIP city longitude, server-assigned
);

create index if not exists idx_analytics_events_ts on analytics_events (ts desc);
create index if not exists idx_analytics_events_session on analytics_events (session_id);
create index if not exists idx_analytics_events_type on analytics_events (type);

-- Admin query views: ordered event sequence per session (session replay / path
-- analysis) and per-visitor funnel step counts over a rolling 30-day window.
create or replace view v_session_paths as
  select
    session_id,
    visitor_id,
    min(ts) as session_started,
    max(ts) as session_ended,
    count(*) as event_count,
    array_agg(type order by ts) as event_types,
    array_agg(properties->>'path' order by ts) as paths
  from analytics_events
  group by session_id, visitor_id;

create or replace view v_visitor_funnels as
  select
    visitor_id,
    count(distinct session_id) as total_sessions,
    count(distinct case when type = 'view_item' then session_id end) as viewed_items,
    count(distinct case when type = 'add_to_cart' then session_id end) as added_to_cart,
    count(distinct case when type = 'begin_checkout' then session_id end) as began_checkout,
    count(distinct case when type = 'add_payment_info' then session_id end) as added_payment,
    count(distinct case when type = 'purchase' then session_id end) as purchased,
    min(ts) as first_seen,
    max(ts) as last_seen
  from analytics_events
  where ts > now() - interval '30 days'
  group by visitor_id;

-- Retention: enforced by binary/src/analytics.rs purge_expired (90 days, nightly).
-- No raw IP storage; country/city from GeoIP only.