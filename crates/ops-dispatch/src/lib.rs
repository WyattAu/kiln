//! Last-mile dispatch domain (food-ops vertical).
//!
//! Riders, delivery zones, and order assignments. The assignment state
//! machine uses the same compare-and-set claim discipline as the
//! payment pipeline: transitions are single-row `UPDATE … WHERE
//! status = …` statements, so two dispatchers (or a manual admin
//! action racing a scheduler) can never double-assign an order.
//!
//! Layout:
//! - [`geo`] — pure geospatial math (haversine, point-in-polygon, ETA
//!   estimates); no `PostGIS` required, works on plain `lat/lng`.
//! - [`assignment`] — assignment state machine types.
//! - [`schema`] — gated DDL for `PostGIS`-backed tables; call
//!   [`schema::apply_dispatch_schema`] ONLY from food-ops binaries
//!   (commerce brands never invoke it — no `PostGIS` dependency).

pub mod assignment;
pub mod geo;
pub mod schema;
