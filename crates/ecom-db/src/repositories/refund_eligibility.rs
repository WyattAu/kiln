//! Refund eligibility engine.
//!
//! Determines whether an order may receive a (partial) refund based on the
//! configured policy windows, the order's age, and the amounts already
//! committed against the order total.

use rust_decimal::Decimal;

use crate::repositories::order_repo::OrderRow;
use crate::repositories::refund_repo::RefundRow;

/// Categorised refund reason. Each category maps to a different policy window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum ReasonCategory {
    Damaged,
    NotReceived,
    WrongItem,
    ChangedMind,
    Quality,
    Other,
}

impl ReasonCategory {
    /// Parse a reason category from its wire/database string.
    ///
    /// # Errors
    ///
    /// Returns `None` for an unknown category string.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "damaged" => Some(Self::Damaged),
            "not_received" => Some(Self::NotReceived),
            "wrong_item" => Some(Self::WrongItem),
            "changed_mind" => Some(Self::ChangedMind),
            "quality" => Some(Self::Quality),
            "other" => Some(Self::Other),
            _ => None,
        }
    }

    /// Returns the string representation matching the database.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Damaged => "damaged",
            Self::NotReceived => "not_received",
            Self::WrongItem => "wrong_item",
            Self::ChangedMind => "changed_mind",
            Self::Quality => "quality",
            Self::Other => "other",
        }
    }
}

/// Policy configuration for refund eligibility windows.
#[derive(Debug, Clone, Copy)]
pub struct RefundPolicy {
    /// Days after which a "changed mind" refund is no longer eligible.
    pub changed_mind_days: i64,
    /// Days after which a "quality"/"damaged" refund is no longer eligible.
    pub quality_days: i64,
}

impl Default for RefundPolicy {
    fn default() -> Self {
        Self {
            changed_mind_days: 30,
            quality_days: 60,
        }
    }
}

/// Result of an eligibility check.
#[derive(Debug, Clone)]
pub struct RefundEligibility {
    /// `true` when a new refund may be created for this order.
    pub eligible: bool,
    /// Human-readable reason when `eligible` is `false`.
    pub reason: String,
    /// Whole days elapsed since the order was created.
    pub days_since_order: i64,
    /// Order total — the absolute cap on refundable amount.
    pub max_refund_amount: Decimal,
    /// Amount already committed via non-rejected refunds.
    pub already_refunded: Decimal,
}

impl RefundEligibility {
    /// Remaining amount that may still be refunded against this order.
    #[must_use]
    pub fn remaining(&self) -> Decimal {
        (self.max_refund_amount - self.already_refunded).max(Decimal::ZERO)
    }
}

/// Check whether `order` is eligible for a refund of the given `category`,
/// accounting for `existing_refunds` already committed against it.
///
/// # Time windows
/// - `changed_mind` → `changed_mind_days` (default 30)
/// - `quality` / `damaged` → `quality_days` (default 60)
/// - `not_received` / `wrong_item` / `other` → no time limit
///
/// # Amount caps
/// The sum of all non-rejected/non-failed refunds must not exceed the order
/// total.
#[must_use]
#[allow(clippy::needless_pass_by_value)]
pub fn check_eligibility(
    order: &OrderRow,
    existing_refunds: &[RefundRow],
    category: ReasonCategory,
    policy: &RefundPolicy,
    now: chrono::DateTime<chrono::Utc>,
) -> RefundEligibility {
    let days_since_order = (now - order.created_at).num_days().max(0);

    let already_refunded: Decimal = existing_refunds
        .iter()
        .filter(|r| !matches!(r.status.as_str(), "rejected" | "failed"))
        .map(|r| r.amount)
        .sum();

    let max_refund_amount = order.total;

    let mut reason = String::new();

    // Time-window check.
    let within_window = match category {
        ReasonCategory::ChangedMind => {
            if days_since_order > policy.changed_mind_days {
                reason = format!(
                    "Changed-mind refunds must be requested within {} days of ordering ({} days elapsed)",
                    policy.changed_mind_days, days_since_order
                );
                false
            } else {
                true
            }
        }
        ReasonCategory::Quality | ReasonCategory::Damaged => {
            if days_since_order > policy.quality_days {
                reason = format!(
                    "Quality/damaged refunds must be requested within {} days of ordering ({} days elapsed)",
                    policy.quality_days, days_since_order
                );
                false
            } else {
                true
            }
        }
        ReasonCategory::NotReceived | ReasonCategory::WrongItem | ReasonCategory::Other => true,
    };

    // Amount cap check.
    let amount_ok = already_refunded < max_refund_amount;
    if within_window && !amount_ok {
        reason = "Order has already been fully refunded".to_string();
    }

    let eligible = within_window && amount_ok;

    RefundEligibility {
        eligible,
        reason,
        days_since_order,
        max_refund_amount,
        already_refunded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};
    use rust_decimal::Decimal;
    use uuid::Uuid;

    fn make_order(total: Decimal, age_days: i64) -> OrderRow {
        OrderRow {
            user_id: None,
            credit_applied: Decimal::ZERO,
            id: Uuid::new_v4(),
            order_number: "KP-TEST".into(),
            email: "cust@example.com".into(),
            first_name: "Test".into(),
            last_name: "User".into(),
            phone: None,
            notes: None,
            gift_wrap: false,
            gift_message: None,
            subtotal: total,
            shipping_cost: Decimal::ZERO,
            discount_amount: Decimal::ZERO,
            promo_code: None,
            insurance_enabled: false,
            insurance_fee: Decimal::ZERO,
            wire_payment_reported_at: None,
            total,
            status: "delivered".into(),
            secure_token: Uuid::new_v4(),
            shipping_address: None,
            billing_address: None,
            payment_method: "crypto".into(),
            created_at: Utc::now() - Duration::try_days(age_days).unwrap(),
            updated_at: Utc::now(),
            invoice_number: None,
            invoice_sent_at: None,
            shipping_email_sent_at: None,
            delivered_email_sent_at: None,
            locale: "en".into(),
            display_currency: "GBP".into(),
            display_total: total,
            fx_rate_locked: Decimal::ONE,
            fx_rate_locked_at: Utc::now(),
            fx_rate_source: "ecb_14:15+boe_16:00".into(),
            fx_rate_lock_expires_at: Utc::now(),
            fulfilment_method: "shipment".to_string(),
            vendor_id: None,
            locker_site_id: None,
            scheduled_for: None,
            scheduled_release_notified_at: None,
            tip_amount: Decimal::ZERO,
            delivery_address: None,
        }
    }

    fn refund(status: &str, amount: Decimal) -> RefundRow {
        RefundRow {
            id: Uuid::new_v4(),
            order_id: Uuid::new_v4(),
            payment_id: None,
            amount,
            reason: "x".into(),
            status: status.into(),
            processed_by: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            processed_at: None,
            notes: None,
            reason_category: None,
            customer_requested: None,
            refund_method: None,
            customer_message: None,
            admin_notes: None,
            tracking_number: None,
            return_received: None,
            return_received_at: None,
        }
    }

    fn policy() -> RefundPolicy {
        RefundPolicy::default()
    }

    #[test]
    fn changed_mind_within_window_is_eligible() {
        let order = make_order(Decimal::new(10000, 2), 10);
        let elig = check_eligibility(
            &order,
            &[],
            ReasonCategory::ChangedMind,
            &policy(),
            Utc::now(),
        );
        assert!(elig.eligible);
        assert_eq!(elig.already_refunded, Decimal::ZERO);
        assert_eq!(elig.remaining(), Decimal::new(10000, 2));
    }

    #[test]
    fn changed_mind_outside_window_is_rejected() {
        let order = make_order(Decimal::new(10000, 2), 45);
        let elig = check_eligibility(
            &order,
            &[],
            ReasonCategory::ChangedMind,
            &policy(),
            Utc::now(),
        );
        assert!(!elig.eligible);
        assert!(elig.reason.contains("30 days"));
    }

    #[test]
    fn quality_within_extended_window_is_eligible() {
        let order = make_order(Decimal::new(10000, 2), 45);
        let elig = check_eligibility(&order, &[], ReasonCategory::Quality, &policy(), Utc::now());
        assert!(elig.eligible);
    }

    #[test]
    fn quality_outside_extended_window_is_rejected() {
        let order = make_order(Decimal::new(10000, 2), 75);
        let elig = check_eligibility(&order, &[], ReasonCategory::Quality, &policy(), Utc::now());
        assert!(!elig.eligible);
        assert!(elig.reason.contains("60 days"));
    }

    #[test]
    fn not_received_has_no_time_limit() {
        let order = make_order(Decimal::new(10000, 2), 365);
        let elig = check_eligibility(
            &order,
            &[],
            ReasonCategory::NotReceived,
            &policy(),
            Utc::now(),
        );
        assert!(elig.eligible);
    }

    #[test]
    fn fully_refunded_order_is_not_eligible() {
        let order = make_order(Decimal::new(10000, 2), 5);
        let refunds = vec![refund("completed", Decimal::new(10000, 2))];
        let elig = check_eligibility(
            &order,
            &refunds,
            ReasonCategory::Damaged,
            &policy(),
            Utc::now(),
        );
        assert!(!elig.eligible);
        assert!(elig.reason.contains("fully refunded"));
    }

    #[test]
    fn partial_refund_allows_remaining() {
        let order = make_order(Decimal::new(10000, 2), 5);
        // 40.00 already refunded.
        let refunds = vec![refund("completed", Decimal::new(4000, 2))];
        let elig = check_eligibility(
            &order,
            &refunds,
            ReasonCategory::Damaged,
            &policy(),
            Utc::now(),
        );
        assert!(elig.eligible);
        assert_eq!(elig.already_refunded, Decimal::new(4000, 2));
        assert_eq!(elig.remaining(), Decimal::new(6000, 2));
    }

    #[test]
    fn rejected_refunds_do_not_count_against_total() {
        let order = make_order(Decimal::new(10000, 2), 5);
        let refunds = vec![refund("rejected", Decimal::new(10000, 2))];
        let elig = check_eligibility(
            &order,
            &refunds,
            ReasonCategory::ChangedMind,
            &policy(),
            Utc::now(),
        );
        assert!(elig.eligible);
        assert_eq!(elig.already_refunded, Decimal::ZERO);
    }

    #[test]
    fn failed_refunds_do_not_count_against_total() {
        let order = make_order(Decimal::new(10000, 2), 5);
        let refunds = vec![refund("failed", Decimal::new(10000, 2))];
        let elig = check_eligibility(
            &order,
            &refunds,
            ReasonCategory::ChangedMind,
            &policy(),
            Utc::now(),
        );
        assert!(elig.eligible);
    }

    #[test]
    fn reason_category_roundtrip() {
        for s in [
            "damaged",
            "not_received",
            "wrong_item",
            "changed_mind",
            "quality",
            "other",
        ] {
            let parsed = ReasonCategory::parse(s).unwrap_or_else(|| panic!("{s}"));
            assert_eq!(parsed.as_str(), s);
        }
        assert!(ReasonCategory::parse("bogus").is_none());
    }
}
