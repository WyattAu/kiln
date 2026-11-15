//! Effective-dated duty schedule graph.
//!
//! A [`ScheduleGraph`] holds duty entries keyed by HS-code prefix and
//! origin, each valid over a date window. Resolution at a point in
//! time picks the most specific base rate (longest HS prefix wins;
//! country-specific beats ANY; latest effective-from breaks ties) and
//! sums any additive layers (Section 301 / 232 style trade remedies)
//! matching the same day. Total duty is computed in integer minor
//! units - no floating point touches money.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// Duty rate in basis points of goods value (470 bp = 4.7%).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasisPoints(pub i64);

/// Compute duty in minor units: floor(`value * bp / 10_000`).
#[must_use]
pub fn duty_minor(value_minor: u64, bp: i64) -> u64 {
    if bp <= 0 {
        return 0;
    }
    let product = u128::from(value_minor) * u128::from(bp.unsigned_abs());
    u64::try_from(product / 10_000).unwrap_or(u64::MAX)
}

/// Import origin: a specific ISO country code, or a wildcard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    /// Wildcard: the entry applies regardless of origin country.
    Any,
    /// A specific ISO country code (e.g. `CN`).
    Country(String),
}

impl Origin {
    /// Build a country origin from an ISO code (uppercased).
    #[must_use]
    #[allow(clippy::missing_const_for_fn)] // allocates via to_ascii_uppercase
    pub fn country(code: &str) -> Self {
        Self::Country(code.to_ascii_uppercase())
    }

    fn matches(&self, origin: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Country(c) => c == origin,
        }
    }

    /// Country-specific entries rank above wildcards.
    const fn rank(&self) -> u8 {
        match self {
            Self::Any => 0,
            Self::Country(_) => 1,
        }
    }
}

/// Base duty vs additive trade-remedy layer (Section 301/232 style).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    /// The primary duty rate for the HS code + origin.
    Base,
    /// An additive trade-remedy layer stacked on the base rate.
    Additive,
}

/// One duty schedule entry: a rate for an HS prefix + origin, valid on
/// the window from `effective_from` to `effective_to` (inclusive).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleEntry {
    /// HS-code prefix (longer prefixes are more specific).
    pub hs_prefix: String,
    /// Import origin the entry applies to.
    pub origin: Origin,
    /// First date the entry is effective.
    pub effective_from: NaiveDate,
    /// Last date the entry is effective (inclusive) when bounded.
    pub effective_to: Option<NaiveDate>,
    /// Basis points of goods value (negative values rejected at insert).
    pub rate_bp: i64,
    /// Human label (e.g. "UK Global Tariff 2026", "Section 301 tranche 3").
    pub label: String,
    /// Base rate or additive layer.
    pub kind: EntryKind,
}

impl ScheduleEntry {
    fn is_effective_on(&self, date: NaiveDate) -> bool {
        self.effective_from <= date && self.effective_to.is_none_or(|to| date <= to)
    }

    fn hs_specificity(&self, hs_code: &str) -> Option<usize> {
        if hs_code.starts_with(&self.hs_prefix) {
            Some(self.hs_prefix.len())
        } else {
            None
        }
    }
}

/// Insert validation failures.
#[derive(Debug, thiserror::Error)]
pub enum ScheduleError {
    /// The HS prefix must not be empty.
    #[error("hs_prefix must not be empty")]
    EmptyHsPrefix,
    /// Rates are non-negative basis points.
    #[error("rate_bp must not be negative")]
    NegativeRate,
    /// The date window is inverted.
    #[error("effective_to must not precede effective_from")]
    InvertedWindow,
}

/// The schedule graph: an unordered set of entries; resolution derives
/// the answer for any (HS code, origin, date) triple.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScheduleGraph {
    entries: Vec<ScheduleEntry>,
}

/// The result of resolution: the winning base entry and the sum of
/// additive layers effective the same day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDuty {
    /// Winning base rate in basis points.
    pub base_rate_bp: i64,
    /// Label of the winning base entry.
    pub base_label: String,
    /// Sum of additive layer rates effective on the same date.
    pub additive_bp: i64,
    /// Total duty rate: base + additive.
    pub total_rate_bp: i64,
}

impl ScheduleGraph {
    /// An empty graph.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Insert an entry, validating invariants.
    ///
    /// # Errors
    /// Empty HS prefix, negative rate, or inverted date window.
    pub fn insert(&mut self, entry: ScheduleEntry) -> Result<(), ScheduleError> {
        if entry.hs_prefix.is_empty() {
            return Err(ScheduleError::EmptyHsPrefix);
        }
        if entry.rate_bp < 0 {
            return Err(ScheduleError::NegativeRate);
        }
        if let Some(to) = entry.effective_to {
            if to < entry.effective_from {
                return Err(ScheduleError::InvertedWindow);
            }
        }
        self.entries.push(entry);
        Ok(())
    }

    /// All entries, unordered.
    #[must_use]
    pub fn entries(&self) -> &[ScheduleEntry] {
        &self.entries
    }

    /// Resolve the duty stack for (HS code, origin, date).
    ///
    /// Base selection: most specific HS prefix, country-specific over
    /// ANY, latest `effective_from` as the final tie-break. Additive
    /// layers sum independently. `None` when no base entry matches.
    #[must_use]
    pub fn resolve(&self, hs_code: &str, origin: &str, on_date: NaiveDate) -> Option<ResolvedDuty> {
        let mut best_base: Option<(&ScheduleEntry, (usize, u8, NaiveDate))> = None;
        let mut additive_bp = 0i64;

        for entry in &self.entries {
            if !entry.is_effective_on(on_date) || !entry.origin.matches(origin) {
                continue;
            }
            let Some(specificity) = entry.hs_specificity(hs_code) else {
                continue;
            };
            let rank = (specificity, entry.origin.rank(), entry.effective_from);
            match entry.kind {
                EntryKind::Base => {
                    if best_base.is_none_or(|(_, best_rank)| rank > best_rank) {
                        best_base = Some((entry, rank));
                    }
                }
                EntryKind::Additive => {
                    additive_bp += entry.rate_bp;
                }
            }
        }

        let (base, _) = best_base?;
        let base_rate_bp = base.rate_bp;
        let base_label = base.label.clone();
        Some(ResolvedDuty {
            base_rate_bp,
            base_label,
            additive_bp,
            total_rate_bp: base_rate_bp + additive_bp,
        })
    }

    /// Convenience: total duty in minor units for a goods value.
    /// `None` when no base entry matches.
    #[must_use]
    pub fn duty_for(
        &self,
        hs_code: &str,
        origin: &str,
        on_date: NaiveDate,
        value_minor: u64,
    ) -> Option<u64> {
        let resolved = self.resolve(hs_code, origin, on_date)?;
        Some(duty_minor(value_minor, resolved.total_rate_bp))
    }
}
