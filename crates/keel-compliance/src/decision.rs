//! The gate: pass/block decisions with an append-only evidence log.
//!
//! A SKU passes only when every required document for its HS prefix ×
//! lane is present in the merchant's provided set. Unknown HS prefixes
//! (no matrix entry) BLOCK by default - default-deny is the liability
//! firewall (Keel plan Section 5.3: "deliberately annoying").
//!
//! Every decision is recorded as a [`GateLogEntry`] - the evidence
//! store a regulator or insurer asks for (Keel plan Section 10.3).

use serde::{Deserialize, Serialize};

use crate::matrix::{Lane, RequiredDoc, RequirementsMatrix};

/// What the merchant presented for one required document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvidedDoc {
    /// The document kind this satisfies.
    pub doc: RequiredDoc,
    /// Document reference (certificate number, file id, ...).
    pub reference: String,
}

/// The outcome for one SKU against one lane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum GateOutcome {
    /// All required documents present.
    Pass,
    /// Blocked: missing documents (listed).
    Blocked {
        /// The missing documents.
        missing: Vec<MissingDoc>,
    },
    /// Blocked: no matrix entry covers this HS prefix on this lane
    /// (default-deny; add a matrix entry or the SKU stays out).
    Ungated,
}

/// A document the gate requires but the merchant did not provide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingDoc {
    /// The missing document kind.
    pub doc: RequiredDoc,
    /// Human-readable name.
    pub display: String,
}

/// Append-only gate decision log entry (the evidence store).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateLogEntry {
    /// Monotonic sequence within the log.
    pub seq: u64,
    /// Merchant identifier.
    pub merchant_id: String,
    /// HS code of the gated SKU.
    pub hs_code: String,
    /// Destination lane.
    pub lane: Lane,
    /// Pass or block (with missing docs).
    pub outcome: GateOutcome,
    /// When the decision was made (RFC 3339, caller-supplied for
    /// determinism in tests).
    pub decided_at: String,
}

/// Evaluate a SKU against the matrix.
#[must_use]
pub fn evaluate(
    matrix: &RequirementsMatrix,
    hs_code: &str,
    lane: Lane,
    provided: &[ProvidedDoc],
) -> GateOutcome {
    let required = matrix.required_docs_for(hs_code, lane);
    if required.is_empty() {
        return GateOutcome::Ungated;
    }
    let missing: Vec<MissingDoc> = required
        .iter()
        .filter(|req| {
            !provided
                .iter()
                .any(|p| p.doc == **req && !p.reference.is_empty())
        })
        .map(|req| MissingDoc {
            doc: req.clone(),
            display: req.display().to_string(),
        })
        .collect();
    if missing.is_empty() {
        GateOutcome::Pass
    } else {
        GateOutcome::Blocked { missing }
    }
}

/// Append-only evidence log.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct GateLog {
    entries: Vec<GateLogEntry>,
    next_seq: u64,
}

impl GateLog {
    /// An empty log.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_seq: 1,
        }
    }

    /// Evaluate and append the decision to the evidence log.
    pub fn gate(
        &mut self,
        matrix: &RequirementsMatrix,
        merchant_id: &str,
        hs_code: &str,
        lane: Lane,
        provided: &[ProvidedDoc],
        decided_at: &str,
    ) -> GateOutcome {
        let outcome = evaluate(matrix, hs_code, lane, provided);
        self.entries.push(GateLogEntry {
            seq: self.next_seq,
            merchant_id: merchant_id.to_string(),
            hs_code: hs_code.to_string(),
            lane,
            outcome: outcome.clone(),
            decided_at: decided_at.to_string(),
        });
        self.next_seq += 1;
        outcome
    }

    /// The evidence log, oldest first.
    #[must_use]
    pub fn entries(&self) -> &[GateLogEntry] {
        &self.entries
    }

    /// Number of logged decisions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether any decision has been logged.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
