//! Compliance requirements matrix (K4).
//!
//! Per HS-code prefix × destination lane, the required document set a
//! merchant must present before a PO can be created. The matrix is
//! data: entries are inserted, never mutated; corrections are new
//! entries (the gate history is the audit trail). Lookup is
//! longest-prefix-wins per lane.

use serde::{Deserialize, Serialize};

/// Destination lane for a PO (Keel plan Section 6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum Lane {
    /// United Kingdom (phase 1).
    Uk,
    /// United States (phase 2).
    Us,
    /// European Union (phase 3, partner bonded warehouse).
    Eu,
}

/// A document the merchant must present for a gated SKU.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum RequiredDoc {
    /// UKCA conformity mark (UK).
    Ukca,
    /// CE conformity mark (EU).
    Ce,
    /// EU responsible person appointment (GPSR).
    GpsrResponsiblePerson,
    /// Product safety documentation.
    ProductSafetyDoc,
    /// CPSC compliance (US consumer products).
    Cpsc,
    /// FCC authorisation (US electronics).
    Fcc,
    /// FDA registration (US food-contact/cosmetics adjacent).
    Fda,
    /// UN 38.3 lithium battery test summary.
    LithiumUn383,
    /// EU Product Identifier readiness (Nov 2026 regime).
    ProductIdentifier,
}

impl RequiredDoc {
    /// Human-readable name for gate logs and merchant UIs.
    #[must_use]
    #[allow(clippy::missing_const_for_fn)] // match cannot be const-stable on MSRV
    pub fn display(&self) -> &'static str {
        match self {
            Self::Ukca => "UKCA conformity mark",
            Self::Ce => "CE conformity mark",
            Self::GpsrResponsiblePerson => "EU responsible person (GPSR)",
            Self::ProductSafetyDoc => "Product safety documentation",
            Self::Cpsc => "CPSC compliance",
            Self::Fcc => "FCC authorisation",
            Self::Fda => "FDA registration",
            Self::LithiumUn383 => "UN 38.3 lithium test summary",
            Self::ProductIdentifier => "EU Product Identifier readiness",
        }
    }
}

/// One requirements-matrix entry: documents required for an HS prefix
/// on a lane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct MatrixEntry {
    /// HS-code prefix (longest prefix wins per lane).
    pub hs_prefix: String,
    /// Destination lane this entry gates.
    pub lane: Lane,
    /// Documents required before a PO may reference this SKU.
    pub required: Vec<RequiredDoc>,
}

/// Matrix insert validation failures.
#[derive(Debug, thiserror::Error)]
pub enum MatrixError {
    /// The HS prefix must not be empty.
    #[error("hs_prefix must not be empty")]
    EmptyHsPrefix,
    /// A requirements list must not be empty (an ungated SKU must be
    /// explicit, not an accident).
    #[error(
        "requirements must not be empty (explicitly use the empty list only for documented exemptions)"
    )]
    EmptyRequirements,
}

/// The requirements matrix: longest-prefix lookup per lane.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct RequirementsMatrix {
    entries: Vec<MatrixEntry>,
}

impl RequirementsMatrix {
    /// An empty matrix (everything ungated until an entry exists).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Insert a matrix entry, validating invariants.
    ///
    /// # Errors
    /// Empty HS prefix or empty requirements list.
    pub fn insert(&mut self, entry: MatrixEntry) -> Result<(), MatrixError> {
        if entry.hs_prefix.is_empty() {
            return Err(MatrixError::EmptyHsPrefix);
        }
        if entry.required.is_empty() {
            return Err(MatrixError::EmptyRequirements);
        }
        self.entries.push(entry);
        Ok(())
    }

    /// All entries, unordered.
    #[must_use]
    pub fn entries(&self) -> &[MatrixEntry] {
        &self.entries
    }

    /// The merged requirements for (HS code, lane): every matching
    /// prefix level contributes (a battery-powered consumer product
    /// needs the electronics base docs AND the lithium doc). Deduped,
    /// order-stable. Empty when nothing covers this prefix on this
    /// lane (the gate treats that as default-deny).
    #[must_use]
    pub fn required_docs_for(&self, hs_code: &str, lane: Lane) -> Vec<RequiredDoc> {
        let mut docs: Vec<RequiredDoc> = Vec::new();
        for e in &self.entries {
            if e.lane == lane && hs_code.starts_with(&e.hs_prefix) {
                for d in &e.required {
                    if !docs.contains(d) {
                        docs.push(d.clone());
                    }
                }
            }
        }
        docs
    }

    /// The single most specific matching entry, if any. Prefer
    /// [`Self::required_docs_for`] for gate decisions.
    #[must_use]
    pub fn requirements_for(&self, hs_code: &str, lane: Lane) -> Option<&MatrixEntry> {
        self.entries
            .iter()
            .filter(|e| e.lane == lane && hs_code.starts_with(&e.hs_prefix))
            .max_by_key(|e| e.hs_prefix.len())
    }
}
