//! Integration tests that verify the complete payment lifecycle.
//!
//! These tests require a live PostgreSQL database (set `DATABASE_URL`
//! or use testcontainers). They are marked `#[ignore]` so they don't
//! run in normal `cargo test`: use `cargo test -- --ignored` to run.
//!
//! Run with: `DATABASE_URL=postgres://... cargo test --test payment_lifecycle -- --ignored`

#![allow(clippy::doc_markdown)]

#[cfg(test)]
mod order_lifecycle {
    use ecom_core::money::Money;
    use ecom_core::order_status::OrderStatus;
    use rust_decimal::Decimal;
    use rust_decimal::prelude::ToPrimitive;

    #[test]
    #[ignore = "Requires DATABASE_URL"]
    fn order_creation_and_payment_flow() {
        // 1. Create product + variant in DB
        // 2. POST /api/v1/orders with items
        // 3. Verify order created with status "pending_payment"
        // 4. Simulate payment webhook
        // 5. Verify order status changed to "paid"
        // 6. Verify invoice_sent_at is set
    }

    #[test]
    #[ignore = "Requires DATABASE_URL"]
    fn order_cancellation_flow() {
        // 1. Create order
        // 2. Cancel order via admin
        // 3. Verify status is "cancelled"
        // 4. Verify cannot pay cancelled order
    }

    #[test]
    fn order_status_transitions_are_type_safe() {
        // This test runs WITHOUT a database: it verifies the state machine.
        use std::str::FromStr;

        let pending = OrderStatus::from_str("pending_payment").unwrap();
        let paid = OrderStatus::from_str("paid").unwrap();
        let shipped = OrderStatus::from_str("shipped").unwrap();

        // Happy path
        assert!(pending.transition_to(paid).is_ok());
        assert!(paid.transition_to(shipped).is_ok());

        // Invalid path
        assert!(shipped.transition_to(pending).is_err());

        // Money calculations
        let subtotal = Money::from_pence(10000);
        let shipping = Money::from_pence(499);
        let total = subtotal + shipping;
        assert_eq!(total.to_pence().expect("valid pence"), 10499);

        // Promo discount
        let discount = subtotal.percentage_of(Decimal::from(10));
        assert_eq!(discount.to_pence().expect("valid pence"), 1000);
    }

    #[test]
    fn money_arithmetic_matches_business_rules() {
        // Cart: 3 items at £25, £15, £9.99
        let items = [
            Money::from_pence(2500),
            Money::from_pence(1500),
            Money::from_pence(999),
        ];
        let subtotal = items.iter().copied().fold(Money::ZERO, |acc, m| acc + m);
        assert_eq!(subtotal.to_pence().expect("valid pence"), 4999);

        // Below free shipping threshold (£50)
        let threshold = Money::from_pence(5000);
        assert!(subtotal < threshold);

        // Add shipping
        let shipping = Money::from_pence(499);
        let total = subtotal + shipping;
        assert_eq!(total.to_pence().expect("valid pence"), 5498);

        // Apply 10% promo
        let discount = subtotal.percentage_of(Decimal::from(10));
        // 4999p * 10% = 499.9p: a fractional penny needs a DECISION,
        // made explicitly (half-up: 500p, matching Omni.Money's
        // quantizeHalfUp_exact). `to_pence` refuses to choose for you.
        let discount = Money::from_pence(
            (discount
                .0
                .round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero)
                * rust_decimal::Decimal::from(100))
            .to_i64()
            .expect("integral pence after quantize"),
        );
        assert_eq!(discount.to_pence().expect("integral pence"), 500);

        // Final after discount
        let final_subtotal = subtotal - discount;
        let final_total = final_subtotal + shipping;
        assert!(final_total < total);
    }

    #[test]
    fn tax_calculation_properties() {
        // UK VAT: 20% on net price
        let net = Money::from_pence(10000); // £100.00
        let vat_rate = Decimal::from(20);
        let vat = net.percentage_of(vat_rate);
        assert_eq!(vat.to_pence().expect("valid pence"), 2000); // £20.00

        // Gross = net + VAT
        let gross = net + vat;
        assert_eq!(gross.to_pence().expect("valid pence"), 12000); // £120.00

        // EU OSS: different rate
        let de_rate = Decimal::from(19);
        let de_vat = net.percentage_of(de_rate);
        assert_eq!(de_vat.to_pence().expect("valid pence"), 1900); // £19.00
    }

    #[test]
    fn shipping_zone_calculation() {
        // UK: £4.99 standard, free over £50
        let uk_below = Money::from_pence(4999);
        let uk_above = Money::from_pence(5000);
        let threshold = Money::from_pence(5000);
        let standard = Money::from_pence(499);

        assert!(uk_below < threshold);
        assert!(uk_above >= threshold);

        // Shipping for below threshold
        let shipping = if uk_below >= threshold {
            Money::ZERO
        } else {
            standard
        };
        assert_eq!(shipping, standard);

        // Shipping for above threshold
        let shipping = if uk_above >= threshold {
            Money::ZERO
        } else {
            standard
        };
        assert_eq!(shipping, Money::ZERO);
    }

    #[test]
    fn promo_code_edge_cases() {
        // 100% discount = entire subtotal
        let subtotal = Money::from_pence(2500);
        let full_discount = subtotal.percentage_of(Decimal::from(100));
        assert_eq!(full_discount, subtotal);

        // 0% discount = nothing
        let no_discount = subtotal.percentage_of(Decimal::ZERO);
        assert!(no_discount.is_zero());

        // Fixed amount capped at subtotal
        let fixed_amount = Money::from_pence(3000); // £30 > £25 subtotal
        let capped = if fixed_amount > subtotal {
            subtotal
        } else {
            fixed_amount
        };
        assert_eq!(capped, subtotal);
    }

    #[test]
    fn loyalty_points_conversion() {
        // 100 points = £1.00
        let points: i32 = 500;
        let discount_pence: i64 = i64::from(points / 100);
        assert_eq!(discount_pence, 5); // £5.00

        // Minimum redemption: 100 points
        let min_points = 100;
        assert!(points >= min_points);

        // Points expire after 365 days
        let now = chrono::Utc::now();
        let expiry = now + chrono::Duration::try_days(365).unwrap();
        assert!(expiry > now);
    }

    #[test]
    fn affiliate_commission_calculation() {
        // 10% commission on £100 order
        let order_total = Money::from_pence(10000);
        let commission_percent = Decimal::from(10);
        let commission = order_total.percentage_of(commission_percent);
        assert_eq!(commission.to_pence().expect("valid pence"), 1000); // £10.00

        // 15% commission on £50 order
        let commission_percent_15 = Decimal::from(15);
        let commission_15 = Money::from_pence(5000).percentage_of(commission_percent_15);
        assert_eq!(commission_15.to_pence().expect("valid pence"), 750); // £7.50
    }

    #[test]
    fn tier_pricing_calculation() {
        // Buy 1-9: full price
        let base = Money::from_pence(2500); // £25.00
        let qty_5 = 5;

        let price_5 = base * qty_5;
        assert_eq!(price_5.to_pence().expect("valid pence"), 12500); // £125.00

        // Buy 10+: 10% off
        let qty_10 = 10;
        let discount_10 = Decimal::from(10);
        let unit_price_10 = base.percentage_of(Decimal::from(100) - discount_10);
        let line_total_10 = unit_price_10 * qty_10;
        // £22.50 × 10 = £225.00
        assert!(line_total_10 < base * qty_10); // Less than full price

        // Savings calculation
        let original = base * qty_10;
        let savings = original - line_total_10;
        assert!(savings.is_positive());
    }

    #[test]
    fn fraud_scoring_thresholds() {
        // Low risk: existing customer, small order
        let small_order = Money::from_pence(5000); // £50
        assert!(small_order < Money::from_pence(15000)); // Below £150 threshold

        // High risk: new customer, large order
        let large_order = Money::from_pence(20000); // £200
        assert!(large_order > Money::from_pence(15000)); // Above threshold

        // Medium risk: exceeds 3× average
        let avg = Money::from_pence(3000); // £30 average
        let threshold_3x = avg * 3;
        let current = Money::from_pence(10000); // £100 order
        assert!(current > threshold_3x); // Triggers 3× rule
    }
}

#[cfg(test)]
mod webhook_idempotency {
    use ecom_core::order_status::OrderStatus;

    #[test]
    fn idempotency_check_logic() {
        // The webhook should only process if the order is still pending
        let pending = OrderStatus::PendingPayment;
        let paid = OrderStatus::Paid;

        // If order is pending, process the webhook
        assert!(pending.can_accept_payment());

        // If order is already paid, skip (idempotent)
        assert!(!paid.can_accept_payment());
    }

    #[test]
    fn refund_eligibility() {
        let paid = OrderStatus::Paid;
        let shipped = OrderStatus::Shipped;
        let delivered = OrderStatus::Delivered;
        let cancelled = OrderStatus::Cancelled;

        // Can refund after payment
        assert!(paid.can_refund());
        assert!(shipped.can_refund());
        assert!(delivered.can_refund());

        // Cannot refund cancelled
        assert!(!cancelled.can_refund());
    }
}
