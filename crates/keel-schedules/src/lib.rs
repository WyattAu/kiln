//! # keel-schedules
//!
//! Keel vertical (import orchestration): effective-dated duty schedule
//! graph for the landed-cost engine (K1 rate substrate). A
//! [`schedule::ScheduleGraph`] holds duty entries keyed by HS-code
//! prefix and origin, each valid over a date window; resolution
//! answers "what duty stack applied to this HS code from this origin
//! on this date" and computes integer minor-unit duty with no
//! floating point.
//!
//! Insert-only by design: corrections are new entries with later
//! effective dates - the schedule history is the audit trail.
pub mod schedule;

pub use schedule::{
    BasisPoints, EntryKind, Origin, ResolvedDuty, ScheduleEntry, ScheduleError, ScheduleGraph,
    duty_minor,
};
