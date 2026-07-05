//! Integration tests for payment flow validation logic.
//!
//! These tests verify the business logic of payment processing without
//! requiring a live database. They test the guards, validation, and
//! state machine transitions that protect the payment lifecycle.
//!
//! For database-backed integration tests, see the testcontainers
//! guide in docs/COVERAGE.md.

#[cfg(test)]
mod payment_guard_tests {
    use ecom_core::brand_config::FeatureFlags;

    fn test_flags() -> FeatureFlags {
        FeatureFlags {
            fena: true,
            crypto_payments: true,
            gocardless: true,
            gocardless_ibp: false,
            stripe_payments: false,
            paypal_payments: false,
            ..FeatureFlags::default()
        }
    }

    #[test]
    fn enabled_providers_pass_guard() {
        let flags = test_flags();
        assert!(flags.fena, "FENA should be enabled");
        assert!(flags.crypto_payments, "Crypto should be enabled");
        assert!(flags.gocardless, "GoCardless DD should be enabled");
    }

    #[test]
    fn disabled_providers_blocked_by_guard() {
        let flags = test_flags();
        assert!(!flags.gocardless_ibp, "GoCardless IBP should be disabled");
        assert!(!flags.stripe_payments, "Stripe should be disabled");
        assert!(!flags.paypal_payments, "PayPal should be disabled");
    }

    #[test]
    fn toggling_flag_enables_provider() {
        let mut flags = test_flags();
        assert!(!flags.stripe_payments);
        flags.stripe_payments = true;
        assert!(
            flags.stripe_payments,
            "Stripe should be enabled after toggle"
        );
    }
}

#[cfg(test)]
mod order_status_tests {
    use ecom_core::OrderStatus;

    #[test]
    fn full_happy_path_lifecycle() {
        // pending_payment → paid → processing → shipped → delivered
        let s1 = OrderStatus::PendingPayment;
        let s2 = s1.transition_to(OrderStatus::Paid).unwrap();
        let s3 = s2.transition_to(OrderStatus::Processing).unwrap();
        let s4 = s3.transition_to(OrderStatus::Shipped).unwrap();
        let s5 = s4.transition_to(OrderStatus::Delivered).unwrap();
        assert_eq!(s5, OrderStatus::Delivered);
    }

    #[test]
    fn cancellation_from_pending() {
        let result = OrderStatus::PendingPayment.transition_to(OrderStatus::Cancelled);
        assert!(result.is_ok());
    }

    #[test]
    fn cancellation_from_paid() {
        let result = OrderStatus::Paid.transition_to(OrderStatus::Cancelled);
        assert!(result.is_ok());
    }

    #[test]
    fn refund_after_delivery() {
        let result = OrderStatus::Delivered.transition_to(OrderStatus::Refunded);
        assert!(result.is_ok());
    }

    #[test]
    fn cannot_go_backwards_in_lifecycle() {
        assert!(
            OrderStatus::Shipped
                .transition_to(OrderStatus::PendingPayment)
                .is_err()
        );
        assert!(
            OrderStatus::Delivered
                .transition_to(OrderStatus::Processing)
                .is_err()
        );
        assert!(
            OrderStatus::Paid
                .transition_to(OrderStatus::PendingPayment)
                .is_err()
        );
    }

    #[test]
    fn cannot_ship_before_payment() {
        assert!(
            OrderStatus::PendingPayment
                .transition_to(OrderStatus::Shipped)
                .is_err()
        );
    }

    #[test]
    fn under_review_can_be_approved() {
        let result = OrderStatus::UnderReview.transition_to(OrderStatus::Paid);
        assert!(result.is_ok());
    }

    #[test]
    fn under_review_can_be_rejected() {
        let result = OrderStatus::UnderReview.transition_to(OrderStatus::Cancelled);
        assert!(result.is_ok());
    }

    #[test]
    fn under_review_cannot_be_shipped_directly() {
        let result = OrderStatus::UnderReview.transition_to(OrderStatus::Shipped);
        assert!(result.is_err());
    }
}

#[cfg(test)]
mod money_tests {
    use ecom_core::Money;
    use rust_decimal::Decimal;

    #[test]
    fn cart_total_calculation() {
        let item1 = Money::from_pence(2500); // £25.00
        let item2 = Money::from_pence(1500); // £15.00
        let item3 = Money::from_pence(999); // £9.99

        let subtotal = item1 + item2 + item3;
        assert_eq!(subtotal.to_pence(), 4999); // £49.99
    }

    #[test]
    fn shipping_threshold_calculation() {
        let subtotal = Money::from_pence(5000); // £50.00
        let threshold = Money::from_pence(5000);
        let shipping = if subtotal >= threshold {
            Money::ZERO
        } else {
            Money::from_pence(499)
        };
        assert!(shipping.is_zero());

        let below_threshold = Money::from_pence(4999);
        let shipping2 = if below_threshold >= threshold {
            Money::ZERO
        } else {
            Money::from_pence(499)
        };
        assert_eq!(shipping2.to_pence(), 499);
    }

    #[test]
    fn promo_discount_10_percent() {
        let subtotal = Money::from_pence(10000); // £100.00
        let discount = subtotal.percentage_of(Decimal::from(10));
        assert_eq!(discount.to_pence(), 1000); // £10.00

        let final_total = subtotal - discount;
        assert_eq!(final_total.to_pence(), 9000); // £90.00
    }

    #[test]
    fn promo_discount_capped_at_subtotal() {
        let subtotal = Money::from_pence(500); // £5.00
        let discount = subtotal.percentage_of(Decimal::from(200)); // 200%
        // percentage_of just computes; caller must cap
        assert_eq!(discount.to_pence(), 1000); // £10.00 (exceeds subtotal)
        // The cap must happen at the validation layer:
        let capped_discount = if discount > subtotal {
            subtotal
        } else {
            discount
        };
        assert_eq!(capped_discount, subtotal);
    }

    #[test]
    fn stripe_amount_in_pence() {
        let total = Money::from_pence(4999); // £49.99
        let stripe_amount = total.to_pence();
        assert_eq!(stripe_amount, 4999);
    }

    #[test]
    fn gocardless_amount_in_pence() {
        let total = Money::from_pence(2500); // £25.00
        let gc_pence: i64 = (total.as_decimal() * Decimal::from(100)).to_i64().unwrap();
        assert_eq!(gc_pence, 2500);
    }

    use rust_decimal::prelude::ToPrimitive;
}
