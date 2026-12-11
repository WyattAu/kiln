//! Multi-vendor marketplace plane (food-ops vertical).
//!
//! Third-party sellers (kitchens, brands) onboard onto a deployment
//! with commission splits computed in exact decimal arithmetic —
//! never floats. Splits always conserve the subtotal to the penny:
//! the platform absorbs rounding remainder so vendor payouts are
//! predictable and reconciliation is exact.
//!
//! Layout:
//! - [`vendor`] — vendor entities, catalog partitioning types.
//! - [`commission`] — exact splits and ledger entries.
//! - [`schema`] — gated DDL; food-ops binaries only.

pub mod commission;
pub mod schema;
pub mod vendor;
