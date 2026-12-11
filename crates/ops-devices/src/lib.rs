//! Vending-machine and food-locker device plane (food-ops vertical).
//!
//! Devices are `IoT` endpoints: they authenticate with per-device
//! secrets, ingest telemetry, and receive commands (vend, unlock,
//! status LED) over an at-least-once channel with idempotent command
//! ids and timeout-based reclaim — the same delivery semantics as the
//! engine's job queue, generalized to devices.
//!
//! Layout:
//! - [`identity`] — per-device credentials (hashed secrets,
//!   constant-time verification).
//! - [`commands`] — in-memory command queue with ack + reclaim (the
//!   port that the durable Postgres-backed store implements via
//!   [`schema`] DDL).
//! - [`telemetry`] — validated telemetry frames.
//! - [`schema`] — gated DDL; food-ops binaries only.

pub mod commands;
pub mod driver;
pub mod identity;
pub mod schema;
pub mod telemetry;
