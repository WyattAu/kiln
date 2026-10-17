//! Fraud detection rules engine.
//!
//! Evaluates orders at creation time using configurable rules.
//! Each rule adds points to a risk score. The total score determines
//! the risk level: low (< 30), medium (30-59), high (>= 60).
//!
//! # Threshold policy (`RESEARCH_LOOP` cycle 7, iteration 2)
//!
//! The 30/60 boundaries are operations policy, not derived values. The
//! field's derivation rule (Elkan 2001, *The Foundations of Cost-Sensitive
//! Learning*): `t* = C_FP / (C_FP + C_FN)` from the labeled-outcome cost
//! ratio — re-derive when this estate stores chargeback/confirmation
//! outcomes against scored orders, not before. Calibration
//! (isotonic/Platt) and conformal anomaly detection are rejected until
//! that same trigger: points are not probabilities and there is no
//! labeled calibration set. The thresholds and scores are admin-surface
//! only (`admin_fraud`); never expose them in customer responses —
//! unpublished thresholds are the anti-probing posture (Xiao et al.
//! 2023, Carminati et al. 2023–24 document score-fitting against
//! exposed values).

use ecom_db::repositories::order_repo::OrderRow;
use rust_decimal::Decimal;
use serde::Serialize;
use uuid::Uuid;

/// A single triggered rule with its point value.
#[derive(Debug, Clone, Serialize)]
pub struct TriggeredRule {
    pub rule: &'static str,
    pub description: &'static str,
    pub points: i32,
}

/// Result of evaluating an order for fraud risk.
#[derive(Debug, Clone, Serialize)]
pub struct FraudAssessment {
    pub risk_score: i32,
    pub risk_level: &'static str,
    pub triggered_rules: Vec<TriggeredRule>,
}

impl FraudAssessment {
    /// An assessment with no triggered rules (lowest risk).
    pub const fn clean() -> Self {
        Self {
            risk_score: 0,
            risk_level: "low",
            triggered_rules: Vec::new(),
        }
    }
}

/// Context available to the rules engine for evaluation.
pub struct FraudContext<'a> {
    pub order: &'a OrderRow,
    pub user_id: Option<Uuid>,
    pub is_new_user: bool,
    pub previous_order_count: i64,
    pub previous_avg_order_value: Decimal,
}

/// The risk band for a score: low (< 30), medium (30–59), high (≥ 60).
///
/// Extracted from `assess` so the classification is testable in
/// isolation — and so the boundary numbers live in exactly one place.
/// Proven in the Lean spec (`Omni.Fraud`): total, disjoint, and monotone
/// in the score.
#[must_use]
pub const fn risk_level(score: i32) -> &'static str {
    if score >= 60 {
        "high"
    } else if score >= 30 {
        "medium"
    } else {
        "low"
    }
}

/// Evaluate an order for fraud risk.
///
/// Each rule is evaluated independently. The total score is the sum
/// of all triggered rule points. The risk level is derived from the score:
/// - 0-29: low (auto-approve)
/// - 30-59: medium (flag for review)
/// - 60+: high (flag for review, notify admin)
pub fn assess(ctx: &FraudContext) -> FraudAssessment {
    let mut rules = Vec::with_capacity(5);

    // Rule 1: High-value first order (new user + high value)
    if ctx.is_new_user && ctx.order.total > Decimal::new(15000, 2) {
        rules.push(TriggeredRule {
            rule: "new_account_high_value",
            description: "New account placing a high-value order (>£150)",
            points: 25,
        });
    }

    // Rule 2: Order value significantly exceeds customer average
    if ctx.previous_order_count > 0 && ctx.previous_avg_order_value > Decimal::ZERO {
        let threshold = ctx.previous_avg_order_value * Decimal::from(3);
        if ctx.order.total > threshold {
            rules.push(TriggeredRule {
                rule: "value_exceeds_average_3x",
                description: "Order value exceeds 3x the customer's average",
                points: 20,
            });
        }
    }

    // Rule 3: Very high absolute value (any customer)
    if ctx.order.total > Decimal::new(50000, 2) {
        rules.push(TriggeredRule {
            rule: "very_high_value",
            description: "Order value exceeds £500",
            points: 15,
        });
    }

    // Rule 4: New account with medium-high value
    if ctx.is_new_user && ctx.order.total > Decimal::new(7500, 2) {
        rules.push(TriggeredRule {
            rule: "new_account_medium_value",
            description: "New account with order >£75",
            points: 10,
        });
    }

    // Rule 5: First-time customer with very high value
    if ctx.previous_order_count == 0 && ctx.order.total > Decimal::new(25000, 2) {
        rules.push(TriggeredRule {
            rule: "first_order_very_high",
            description: "First order exceeding £250",
            points: 15,
        });
    }

    let score: i32 = rules.iter().map(|r| r.points).sum();
    let level = risk_level(score);

    FraudAssessment {
        risk_score: score,
        risk_level: level,
        triggered_rules: rules,
    }
}

/// Whether an order should be auto-approved based on its risk level.
#[must_use]
pub fn should_auto_approve(assessment: &FraudAssessment) -> bool {
    assessment.risk_level == "low"
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use uuid::Uuid;

    fn make_order(total_pence: i64) -> OrderRow {
        OrderRow {
            user_id: None,
            credit_applied: Decimal::ZERO,
            id: Uuid::new_v4(),
            order_number: "TEST-001".into(),
            email: "test@example.com".into(),
            first_name: "Test".into(),
            last_name: "User".into(),
            phone: None,
            gift_wrap: false,
            gift_message: None,
            notes: None,
            subtotal: Decimal::new(total_pence, 2),
            shipping_cost: Decimal::ZERO,
            discount_amount: Decimal::ZERO,
            promo_code: None,
            insurance_enabled: false,
            insurance_fee: Decimal::ZERO,
            wire_payment_reported_at: None,
            total: Decimal::new(total_pence, 2),
            status: "pending_payment".into(),
            secure_token: Uuid::new_v4(),
            shipping_address: None,
            billing_address: None,
            payment_method: "crypto".into(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            invoice_number: None,
            invoice_sent_at: None,
            shipping_email_sent_at: None,
            delivered_email_sent_at: None,
            locale: "en".into(),
            display_currency: "GBP".into(),
            display_total: Decimal::new(total_pence, 2),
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

    #[test]
    fn low_risk_existing_customer_small_order() {
        let order = make_order(5000); // £50
        let ctx = FraudContext {
            order: &order,
            user_id: Some(Uuid::new_v4()),
            is_new_user: false,
            previous_order_count: 5,
            previous_avg_order_value: Decimal::new(6000, 2), // £60 avg
        };
        let result = assess(&ctx);
        assert_eq!(result.risk_level, "low");
        assert!(result.triggered_rules.is_empty());
    }

    #[test]
    fn high_risk_new_user_large_order() {
        let order = make_order(20000); // £200
        let ctx = FraudContext {
            order: &order,
            user_id: None,
            is_new_user: true,
            previous_order_count: 0,
            previous_avg_order_value: Decimal::ZERO,
        };
        let result = assess(&ctx);
        assert!(result.risk_score >= 25);
        assert!(
            result
                .triggered_rules
                .iter()
                .any(|r| r.rule == "new_account_high_value")
        );
    }

    #[test]
    fn medium_risk_value_exceeds_average() {
        let order = make_order(30000); // £300
        let ctx = FraudContext {
            order: &order,
            user_id: Some(Uuid::new_v4()),
            is_new_user: false,
            previous_order_count: 3,
            previous_avg_order_value: Decimal::new(8000, 2), // £80 avg, 3x = £240
        };
        let result = assess(&ctx);
        assert!(result.risk_score > 0);
        assert!(
            result
                .triggered_rules
                .iter()
                .any(|r| r.rule == "value_exceeds_average_3x")
        );
    }

    #[test]
    fn auto_approve_low_risk() {
        let assessment = FraudAssessment::clean();
        assert!(should_auto_approve(&assessment));
    }

    #[test]
    fn no_auto_approve_high_risk() {
        let assessment = FraudAssessment {
            risk_score: 65,
            risk_level: "high",
            triggered_rules: vec![],
        };
        assert!(!should_auto_approve(&assessment));
    }

    // ── the classification machine (Omni.Fraud's Rust mirror) ────────

    #[test]
    fn risk_band_boundaries_are_exact() {
        // The boundary quadruple from Omni.Fraud::band_boundaries: the four
        // scores a maintainer will accidentally break first.
        assert_eq!(risk_level(29), "low");
        assert_eq!(risk_level(30), "medium");
        assert_eq!(risk_level(59), "medium");
        assert_eq!(risk_level(60), "high");
    }

    #[test]
    fn risk_band_is_monotone_in_the_score() {
        // A higher score never lands in a strictly lower band — the
        // property that makes the additive rule design safe (more evidence
        // cannot de-escalate). Sweep past every boundary.
        let rank = |level: &str| match level {
            "low" => 0,
            "medium" => 1,
            _ => 2,
        };
        let mut prev = risk_level(0);
        for score in 0..=200i32 {
            let level = risk_level(score);
            assert!(
                rank(level) >= rank(prev),
                "band de-escalated at score {score}: {prev} -> {level}"
            );
            prev = level;
        }
        assert_eq!(prev, "high", "the sweep must end high");
    }

    #[test]
    fn auto_approval_stops_exactly_at_30() {
        // The action gate matches the classification: auto-approve iff low,
        // with the boundary at 30 exactly.
        let assessment = |score: i32| FraudAssessment {
            risk_score: score,
            risk_level: risk_level(score),
            triggered_rules: Vec::new(),
        };
        assert!(should_auto_approve(&assessment(29)));
        assert!(!should_auto_approve(&assessment(30)));
    }
}
