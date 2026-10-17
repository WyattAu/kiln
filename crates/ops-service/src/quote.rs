//! Quote (estimate) state machine + exact-decimal line math.
//!
//! A quote is the trade-services counterpart of a cart: priced labour
//! and material lines that the customer accepts before any job exists.
//! Sent quotes are immutable — changes create a new revision snapshot
//! and supersede the old quote — so the customer's accepted document is
//! always reconstructible.
//!
//! Money discipline mirrors `ops-vendor::commission`: everything routes
//! through [`ecom_core::Money`] (exact decimal, never floats), line
//! totals round to minor units with `MidpointAwayFromZero`, and the
//! quote subtotal is the exact sum of already-rounded line totals.

use chrono::NaiveDate;
use ecom_core::Money;
use rust_decimal::{Decimal, RoundingStrategy};
use uuid::Uuid;

/// Lifecycle of a quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuoteStatus {
    /// Being composed; freely editable, not visible to the customer.
    Draft,
    /// Issued to the customer; immutable from here on (revisions only).
    Sent,
    /// Customer accepted — a job may be created against this quote.
    Accepted,
    /// Customer declined.
    Rejected,
    /// `valid_until` passed without a response.
    Expired,
    /// Replaced by a newer revision after customer-requested changes.
    Superseded,
}

impl QuoteStatus {
    /// The status as stored in the `status` column (and the SQL CHECK
    /// set in [`crate::schema`] — kept in lockstep by a test).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Sent => "sent",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
            Self::Superseded => "superseded",
        }
    }

    /// Whether the quote lifecycle is over (no further transitions).
    /// An accepted quote is terminal *as a quote* — the work continues
    /// as a job, which references `quote_id`.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Accepted | Self::Rejected | Self::Expired | Self::Superseded
        )
    }

    /// The valid source statuses for a CAS transition INTO this status
    /// (the `status = ANY($1)` clause). Empty for the initial status.
    ///
    /// Edges: `draft → sent`, then `sent → accepted | rejected |
    /// expired | superseded`. Drafts are edited in place, never
    /// superseded; accepted quotes are superseded by nobody.
    #[must_use]
    pub const fn predecessors(self) -> &'static [Self] {
        match self {
            Self::Draft => &[],
            Self::Sent => &[Self::Draft],
            Self::Accepted | Self::Rejected | Self::Expired | Self::Superseded => &[Self::Sent],
        }
    }

    /// Is `from → self` a legal CAS edge?
    ///
    /// Match-based rather than `predecessors().contains(&from)`, kept in
    /// lockstep by `transition_predicate_matches_sql_array` below, for
    /// the reason recorded on [`crate::job::JobStatus::accepts_transition_from`]:
    /// aeneas extracts a slice lookup as an unprovable `sorry` but a
    /// `match`-shaped predicate as a real, decidable function. Edge logic
    /// is provable; edge data is not. [`Self::predecessors`] stays the
    /// source for the SQL `status = ANY($1)` clause.
    #[must_use]
    pub const fn accepts_transition_from(self, from: Self) -> bool {
        matches!(
            (self, from),
            (Self::Sent, Self::Draft)
                | (
                    Self::Accepted | Self::Rejected | Self::Expired | Self::Superseded,
                    Self::Sent
                )
        )
    }

    /// Apply a transition, or reject it — the pure form of the
    /// repository's `UPDATE … WHERE status = ANY($1)` guard. [`None`] is
    /// what a CAS matching zero rows means.
    #[must_use]
    pub const fn transition(self, to: Self) -> Option<Self> {
        if to.accepts_transition_from(self) {
            Some(to)
        } else {
            None
        }
    }
}

/// What a quote line charges for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuoteLineKind {
    /// Time on the job — never has a catalogue variant.
    Labour,
    /// Goods drawn from (or consistent with) the shop catalogue; MAY
    /// carry a `product_variant_id`.
    Material,
}

impl QuoteLineKind {
    /// The kind as stored in the `kind` column (SQL CHECK set).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Labour => "labour",
            Self::Material => "material",
        }
    }
}

/// One priced line on a quote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteLine {
    /// Labour or material.
    pub kind: QuoteLineKind,
    /// Catalogue variant, material lines only (`None` for labour).
    pub product_variant_id: Option<Uuid>,
    /// What the customer reads.
    pub description: String,
    /// Hours (labour) or count (materials). Two decimal places; MUST be
    /// positive — the schema CHECK enforces it, this type fails fast.
    pub quantity: Decimal,
    /// Per-unit price. Non-negative.
    pub unit_price: Money,
}

/// Errors from quote money math.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuoteMathError {
    /// Quantity must be strictly positive.
    NonPositiveQuantity,
    /// Prices cannot be negative.
    NegativeUnitPrice,
    /// Decimal overflow during multiplication or summation.
    ArithmeticOverflow,
}

impl QuoteLine {
    /// The billed amount for this line: `quantity × unit_price`,
    /// rounded to minor units (`MidpointAwayFromZero`, matching the
    /// commission-split rounding discipline).
    ///
    /// # Errors
    ///
    /// [`QuoteMathError::NonPositiveQuantity`],
    /// [`QuoteMathError::NegativeUnitPrice`],
    /// [`QuoteMathError::ArithmeticOverflow`].
    pub fn line_total(&self) -> Result<Money, QuoteMathError> {
        if self.quantity <= Decimal::ZERO {
            return Err(QuoteMathError::NonPositiveQuantity);
        }
        if self.unit_price.is_negative() {
            return Err(QuoteMathError::NegativeUnitPrice);
        }
        let raw = self
            .unit_price
            .checked_mul(self.quantity)
            .ok_or(QuoteMathError::ArithmeticOverflow)?;
        Ok(Money::from_decimal(
            raw.as_decimal()
                .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero),
        ))
    }
}

/// The exact sum of the lines' rounded totals. An empty quote totals
/// zero; overflows fail rather than silently truncating.
///
/// # Errors
///
/// Propagates [`QuoteLine::line_total`] errors and sum overflow.
pub fn quote_subtotal(lines: &[QuoteLine]) -> Result<Money, QuoteMathError> {
    let mut subtotal = Money::from_decimal(Decimal::ZERO);
    for line in lines {
        subtotal = subtotal
            .checked_add(line.line_total()?)
            .ok_or(QuoteMathError::ArithmeticOverflow)?;
    }
    Ok(subtotal)
}

/// Whether a quote whose `valid_until` is `valid_until` has expired as
/// of `today`. `None` means "never expires". The boundary date itself
/// is still valid — "valid until" is inclusive.
#[must_use]
pub fn is_expired(valid_until: Option<NaiveDate>, today: NaiveDate) -> bool {
    valid_until.is_some_and(|until| today > until)
}

/// The revision number for the next snapshot of a quote: 1 for the
/// first send, strictly increasing thereafter.
#[must_use]
pub fn next_revision(current_max: Option<i32>) -> i32 {
    current_max.map_or(1, |n| n + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    /// Every quote status — the universe the transition guards range over.
    const ALL: [QuoteStatus; 6] = [
        QuoteStatus::Draft,
        QuoteStatus::Sent,
        QuoteStatus::Accepted,
        QuoteStatus::Rejected,
        QuoteStatus::Expired,
        QuoteStatus::Superseded,
    ];

    fn money(units: &str) -> Money {
        Money::from_decimal(units.parse().expect("valid decimal"))
    }

    fn dec(v: &str) -> Decimal {
        v.parse().expect("valid decimal")
    }

    fn labour(hours: &str, rate: &str) -> QuoteLine {
        QuoteLine {
            kind: QuoteLineKind::Labour,
            product_variant_id: None,
            description: "fitted work".into(),
            quantity: dec(hours),
            unit_price: money(rate),
        }
    }

    #[test]
    fn status_strings_match_the_sql_check_set() {
        let statuses = [
            QuoteStatus::Draft,
            QuoteStatus::Sent,
            QuoteStatus::Accepted,
            QuoteStatus::Rejected,
            QuoteStatus::Expired,
            QuoteStatus::Superseded,
        ];
        let mut wire: Vec<&str> = statuses.iter().map(|s| s.as_str()).collect();
        wire.sort_unstable();
        assert_eq!(
            wire,
            vec![
                "accepted",
                "draft",
                "expired",
                "rejected",
                "sent",
                "superseded"
            ]
        );
    }

    #[test]
    fn quote_lifecycle_edges_are_honest() {
        assert!(QuoteStatus::Draft.predecessors().is_empty());
        assert_eq!(QuoteStatus::Sent.predecessors(), &[QuoteStatus::Draft]);
        for terminal in [
            QuoteStatus::Accepted,
            QuoteStatus::Rejected,
            QuoteStatus::Expired,
            QuoteStatus::Superseded,
        ] {
            assert_eq!(terminal.predecessors(), &[QuoteStatus::Sent]);
            assert!(terminal.is_terminal());
        }
        assert!(!QuoteStatus::Draft.is_terminal());
        assert!(!QuoteStatus::Sent.is_terminal());
    }

    #[test]
    fn transition_predicate_matches_sql_array() {
        // Same lockstep contract as the job machine: the match-based
        // predicate must agree with `predecessors()` on every pair.
        for to in ALL {
            for from in ALL {
                assert_eq!(
                    to.accepts_transition_from(from),
                    to.predecessors().contains(&from),
                    "predicate disagrees with predecessors for {from:?} → {to:?}"
                );
            }
        }
    }

    #[test]
    fn transition_is_exactly_the_predicate() {
        for from in ALL {
            for to in ALL {
                assert_eq!(
                    from.transition(to),
                    if to.accepts_transition_from(from) {
                        Some(to)
                    } else {
                        None
                    },
                    "transition disagrees with predicate for {from:?} → {to:?}"
                );
            }
        }
    }

    #[test]
    fn terminal_quotes_have_no_successors() {
        for from in [
            QuoteStatus::Accepted,
            QuoteStatus::Rejected,
            QuoteStatus::Expired,
            QuoteStatus::Superseded,
        ] {
            for to in ALL {
                assert_eq!(
                    from.transition(to),
                    None,
                    "{from:?} must not transition to {to:?}"
                );
            }
        }
    }

    #[test]
    fn a_sent_quote_has_exactly_four_outcomes() {
        let outcomes: Vec<QuoteStatus> = ALL
            .into_iter()
            .filter(|to| QuoteStatus::Sent.transition(*to).is_some())
            .collect();
        assert_eq!(
            outcomes,
            vec![
                QuoteStatus::Accepted,
                QuoteStatus::Rejected,
                QuoteStatus::Expired,
                QuoteStatus::Superseded
            ]
        );
    }

    #[test]
    fn line_total_rounds_to_minor_units() {
        // 0.33 h at £10.01 = 3.3033 → £3.30.
        assert_eq!(labour("0.33", "10.01").line_total().unwrap(), money("3.30"));
        // 1.25 h at £45.44 = 56.80 exactly — no rounding drift.
        assert_eq!(
            labour("1.25", "45.44").line_total().unwrap(),
            money("56.80")
        );
    }

    #[test]
    fn line_math_rejects_bad_input() {
        assert_eq!(
            labour("0", "45.44").line_total(),
            Err(QuoteMathError::NonPositiveQuantity)
        );
        assert_eq!(
            labour("-2", "45.44").line_total(),
            Err(QuoteMathError::NonPositiveQuantity)
        );
        assert_eq!(
            labour("2", "-45.44").line_total(),
            Err(QuoteMathError::NegativeUnitPrice)
        );
    }

    #[test]
    fn subtotal_is_the_exact_sum_of_rounded_lines() {
        let lines = vec![labour("0.33", "10.01"), labour("1.25", "45.44")];
        let subtotal = quote_subtotal(&lines).unwrap();
        // 3.30 + 56.80 — the sum of ROUNDED totals, never re-rounded.
        assert_eq!(subtotal, money("60.10"));
    }

    #[test]
    fn empty_quote_totals_zero() {
        assert_eq!(quote_subtotal(&[]).unwrap(), money("0"));
    }

    #[test]
    fn expiry_boundary_is_inclusive() {
        let until = NaiveDate::from_ymd_opt(2026, 10, 15).expect("valid date");
        assert!(!is_expired(
            Some(until),
            NaiveDate::from_ymd_opt(2026, 10, 15).expect("valid date")
        ));
        assert!(is_expired(
            Some(until),
            NaiveDate::from_ymd_opt(2026, 10, 16).expect("valid date")
        ));
        assert!(!is_expired(
            None,
            NaiveDate::from_ymd_opt(2099, 1, 1).expect("valid date")
        ));
    }

    #[test]
    fn revisions_increment_from_one() {
        assert_eq!(next_revision(None), 1);
        assert_eq!(next_revision(Some(1)), 2);
        assert_eq!(next_revision(Some(7)), 8);
    }
}
