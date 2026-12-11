//! Trade-services domain (carpentry-first vertical).
//!
//! Quote-to-cash for businesses that sell scheduled work — carpentry,
//! plumbing, roofing, landscaping. The engine's goods plane is
//! cart-centric (`cart → order → pay → fulfil`); this plane is
//! quote-centric (`enquiry → quote → job → invoice`), with money moving
//! at two points (deposit at booking, balance on completion) modelled as
//! two idempotent passes through the existing payment pipeline — no
//! shared-enum churn.
//!
//! Layout:
//! - [`quote`] — the quote (estimate) state machine + exact-decimal
//!   line math; sent quotes are immutable, revisions supersede.
//! - [`billing`] — admin-chosen terms (`deposit_balance` |
//!   `on_completion`) computed into an exactly-conserving payment
//!   schedule; collected via two idempotent passes through the existing
//!   payment pipeline.
//! - [`schedule`] — derived availability: working windows minus booked
//!   ranges minus lead time, plus the full pre-insert booking check.
//!   The `jobs_no_resource_overlap` exclusion constraint stays the
//!   final arbiter; these checks exist for friendly, specific errors.
//! - [`job`] — the job (work-order) state machine; transitions are
//!   claimed with the same compare-and-set discipline as
//!   `ops-dispatch::assignment`, so two dispatchers (or an admin racing
//!   a scheduler) can never double-advance a job.
//! - [`schema`] — gated DDL + CAS transition helpers. Call
//!   [`schema::apply_service_schema`] ONLY from trade-service binaries.
//!
//! **Tenancy**: like the food-ops-only tables (`rider_profiles`,
//! `dispatch_zones`), service tables live OUTSIDE the shared migration
//! chain and outside `apply_schema_patches`. Commerce brands never
//! invoke this crate, so they carry neither the tables nor the
//! `btree_gist` extension. A trade-service binary applies the schema at
//! boot, the same way a food-ops binary applies the dispatch schema.
//!
//! Design doc: `docs/TRADE_SERVICE_VERTICAL.md`.

pub mod billing;
pub mod job;
pub mod quote;
pub mod schedule;
pub mod schema;
pub mod series;
