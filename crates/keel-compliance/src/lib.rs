//! # keel-compliance
//!
//! K4 compliance gate (the liability firewall): per HS-code prefix ×
//! destination lane, the document set a merchant must present before a
//! PO can be created. The gate is deliberately annoying - it is the
//! reason insurers and lawyers let the import business exist (Keel
//! plan Section 5.3).
//!
//! - [`matrix`]: the requirements matrix (data, insert-only,
//!   longest-prefix-wins per lane).
//! - [`decision`]: pass/block evaluation with a default-deny posture
//!   (ungated HS prefixes block), plus the append-only
//!   [`decision::GateLogEntry`] evidence store.
//!
//! Neither the merchant nor the platform "certifies" anything: the
//! merchant warrants legality, the platform verifies document
//! presence, and the gate logs every decision.
pub mod decision;
pub mod matrix;

pub use decision::{GateLog, GateLogEntry, GateOutcome, MissingDoc, ProvidedDoc, evaluate};
pub use matrix::{Lane, MatrixEntry, MatrixError, RequiredDoc, RequirementsMatrix};
