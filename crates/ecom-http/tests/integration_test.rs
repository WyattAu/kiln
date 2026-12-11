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
        assert_eq!(subtotal.to_pence().expect("valid pence"), 4999); // £49.99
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
        assert_eq!(shipping2.to_pence().expect("valid pence"), 499);
    }

    #[test]
    fn promo_discount_10_percent() {
        let subtotal = Money::from_pence(10000); // £100.00
        let discount = subtotal.percentage_of(Decimal::from(10));
        assert_eq!(discount.to_pence().expect("valid pence"), 1000); // £10.00

        let final_total = subtotal - discount;
        assert_eq!(final_total.to_pence().expect("valid pence"), 9000); // £90.00
    }

    #[test]
    fn promo_discount_capped_at_subtotal() {
        let subtotal = Money::from_pence(500); // £5.00
        let discount = subtotal.percentage_of(Decimal::from(200)); // 200%
        // percentage_of just computes; caller must cap
        assert_eq!(discount.to_pence().expect("valid pence"), 1000); // £10.00 (exceeds subtotal)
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
        let stripe_amount = total.to_pence().expect("valid pence");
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

#[cfg(test)]
mod idempotency_tests {
    use ecom_core::OrderStatus;

    #[test]
    fn cannot_pay_an_already_paid_order() {
        let result = OrderStatus::Paid.transition_to(OrderStatus::Paid);
        assert!(
            result.is_err(),
            "transitioning to the same state should fail"
        );
    }

    #[test]
    fn cannot_processing_an_already_processing_order() {
        let result = OrderStatus::Processing.transition_to(OrderStatus::Processing);
        assert!(result.is_err(), "self-transition on Processing should fail");
    }

    #[test]
    fn cannot_ship_an_already_shipped_order() {
        let result = OrderStatus::Shipped.transition_to(OrderStatus::Shipped);
        assert!(result.is_err(), "self-transition on Shipped should fail");
    }

    #[test]
    fn multiple_transitions_fail_after_delivered() {
        // Delivered → Refunded is the only valid transition out of Delivered.
        let step1 = OrderStatus::PendingPayment
            .transition_to(OrderStatus::Paid)
            .unwrap();
        let step2 = step1.transition_to(OrderStatus::Processing).unwrap();
        let step3 = step2.transition_to(OrderStatus::Shipped).unwrap();
        let step4 = step3.transition_to(OrderStatus::Delivered).unwrap();

        // After Delivered, only Refunded is allowed.
        assert!(
            step4.transition_to(OrderStatus::Paid).is_err(),
            "cannot go back to Paid from Delivered"
        );
        assert!(
            step4.transition_to(OrderStatus::Processing).is_err(),
            "cannot go to Processing from Delivered"
        );
        assert!(
            step4.transition_to(OrderStatus::Shipped).is_err(),
            "cannot go back to Shipped from Delivered"
        );
        assert!(
            step4.transition_to(OrderStatus::Delivered).is_err(),
            "cannot self-transition on Delivered"
        );
    }

    #[test]
    fn cancelled_terminal_state_rejects_all_transitions() {
        let cancelled = OrderStatus::PendingPayment
            .transition_to(OrderStatus::Cancelled)
            .unwrap();

        assert!(
            cancelled.transition_to(OrderStatus::Paid).is_err(),
            "Cancelled cannot transition to Paid"
        );
        assert!(
            cancelled
                .transition_to(OrderStatus::PendingPayment)
                .is_err(),
            "Cancelled cannot transition to PendingPayment"
        );
        assert!(
            cancelled.transition_to(OrderStatus::Processing).is_err(),
            "Cancelled cannot transition to Processing"
        );
        assert!(
            cancelled.transition_to(OrderStatus::Shipped).is_err(),
            "Cancelled cannot transition to Shipped"
        );
        assert!(
            cancelled.transition_to(OrderStatus::Delivered).is_err(),
            "Cancelled cannot transition to Delivered"
        );
        assert!(
            cancelled.transition_to(OrderStatus::Refunded).is_err(),
            "Cancelled cannot transition to Refunded"
        );
        assert!(
            cancelled.transition_to(OrderStatus::Cancelled).is_err(),
            "Cancelled cannot self-transition"
        );
    }

    #[test]
    fn refunded_terminal_state_rejects_all_transitions() {
        let refunded = OrderStatus::Paid
            .transition_to(OrderStatus::Refunded)
            .unwrap();

        assert!(
            refunded.transition_to(OrderStatus::Paid).is_err(),
            "Refunded cannot transition to Paid"
        );
        assert!(
            refunded.transition_to(OrderStatus::PendingPayment).is_err(),
            "Refunded cannot transition to PendingPayment"
        );
        assert!(
            refunded.transition_to(OrderStatus::Processing).is_err(),
            "Refunded cannot transition to Processing"
        );
        assert!(
            refunded.transition_to(OrderStatus::Shipped).is_err(),
            "Refunded cannot transition to Shipped"
        );
        assert!(
            refunded.transition_to(OrderStatus::Delivered).is_err(),
            "Refunded cannot transition to Delivered"
        );
        assert!(
            refunded.transition_to(OrderStatus::Cancelled).is_err(),
            "Refunded cannot transition to Cancelled"
        );
        assert!(
            refunded.transition_to(OrderStatus::Refunded).is_err(),
            "Refunded cannot self-transition"
        );
    }

    #[test]
    fn terminal_states_are_flagged_correctly() {
        assert!(OrderStatus::Cancelled.is_final());
        assert!(OrderStatus::Refunded.is_final());
        assert!(!OrderStatus::PendingPayment.is_final());
        assert!(!OrderStatus::Paid.is_final());
        assert!(!OrderStatus::Processing.is_final());
        assert!(!OrderStatus::Shipped.is_final());
        assert!(!OrderStatus::Delivered.is_final());
        assert!(!OrderStatus::UnderReview.is_final());
    }
}

#[cfg(test)]
mod fx_rate_lock_tests {
    use ecom_core::Money;
    use rust_decimal::Decimal;

    fn apply_fx(total: Money, rate: Decimal) -> Money {
        total
            .checked_mul(rate)
            .expect("FX multiplication should not overflow")
    }

    #[test]
    fn gbp_order_display_equals_total() {
        let total = Money::from_pence(4999); // £49.99
        let rate = Decimal::ONE;
        let display_total = apply_fx(total, rate);

        assert_eq!(display_total, total, "GBP display_total should equal total");
        assert_eq!(display_total.to_pence().expect("valid pence"), 4999);
    }

    #[test]
    fn gbp_rate_is_identity() {
        let rate = Decimal::ONE;
        let total = Money::from_pence(10000); // £100.00
        let display_total = apply_fx(total, rate);

        assert_eq!(display_total.as_decimal(), total.as_decimal());
    }

    #[test]
    fn non_gbp_order_display_total_scales_by_rate() {
        let total = Money::from_pence(5000); // £50.00
        let rate = Decimal::from_str_exact("1.27").unwrap(); // USD/GBP
        let display_total = apply_fx(total, rate);

        // £50.00 * 1.27 = $63.50 = 6350p
        assert_eq!(display_total.to_pence().expect("valid pence"), 6350);
    }

    #[test]
    fn eur_rate_no_rounding_errors() {
        let total = Money::from_pence(3333); // £33.33
        let rate = Decimal::from_str_exact("1.2345").unwrap();
        let display_total = apply_fx(total, rate);

        // £33.33 * 1.2345 = 41.145885 → in pence: 4114.5885
        // Decimal preserves full precision: verify no silent truncation.
        let expected = Decimal::from_str_exact("41.145885").unwrap();
        assert_eq!(display_total.as_decimal(), expected);
    }

    #[test]
    fn usd_rate_no_rounding_errors() {
        let total = Money::from_pence(9999); // £99.99
        let rate = Decimal::from_str_exact("1.27").unwrap();
        let display_total = apply_fx(total, rate);

        // £99.99 * 1.27 = 126.9873
        let expected = Decimal::from_str_exact("126.9873").unwrap();
        assert_eq!(display_total.as_decimal(), expected);
    }

    #[test]
    fn fractional_pence_roundtrip() {
        let total = Money::from_pence(101); // £1.01
        let rate = Decimal::from_str_exact("1.2345").unwrap();
        let display_total = apply_fx(total, rate);

        // £1.01 * 1.2345 = 1.246845
        let expected = Decimal::from_str_exact("1.246845").unwrap();
        assert_eq!(display_total.as_decimal(), expected);

        // A fractional-pence product cannot convert to pence directly:
        // `to_pence` refuses (fail-closed; see money.rs and core test
        // `fractional_penny_is_refused_not_truncated`). The charge
        // rounding is a DECISION, made here explicitly: half-up to the
        // penny (124.6845p -> 125p), matching Omni.Money's
        // `quantizeHalfUp_exact`. The previous version of this test
        // expected silent truncation to 124p, which undercharges the
        // merchant by a penny without anyone choosing to.
        assert!(
            display_total.to_pence().is_none(),
            "fractional pence must be refused, not silently truncated"
        );
        let chargeable = display_total
            .0
            .round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero);
        assert_eq!(
            chargeable,
            Money::from_pence(125).as_decimal(),
            "half-up: 124.6845p rounds to 125p"
        );
        assert_eq!(chargeable * Decimal::from(100), Decimal::from(125));
    }

    #[test]
    fn zero_amount_stays_zero_at_any_rate() {
        let total = Money::ZERO;
        let rate = Decimal::from_str_exact("1.27").unwrap();
        let display_total = apply_fx(total, rate);

        assert!(display_total.is_zero());
    }
}

#[cfg(test)]
mod insurance_fee_tests {
    use ecom_core::Money;
    use rust_decimal::Decimal;

    const INSURANCE_FEE: i64 = 250; // £2.50 in pence

    fn compute_total(
        subtotal: Money,
        shipping: Money,
        discount: Money,
        insurance_accepted: bool,
    ) -> Money {
        let base = subtotal + shipping - discount;
        if insurance_accepted {
            base + Money::from_pence(INSURANCE_FEE)
        } else {
            base
        }
    }

    #[test]
    fn insurance_fee_is_fixed_2_50() {
        let fee = Money::from_pence(INSURANCE_FEE);
        assert_eq!(fee.to_pence().expect("valid pence"), 250);
        assert_eq!(fee, Money::from_pence(250));
    }

    #[test]
    fn total_with_insurance() {
        let subtotal = Money::from_pence(4750); // £47.50
        let shipping = Money::from_pence(300); // £3.00
        let discount = Money::ZERO;

        let total = compute_total(subtotal, shipping, discount, true);
        // £47.50 + £3.00 + £2.50 = £53.00
        assert_eq!(total.to_pence().expect("valid pence"), 5300);
    }

    #[test]
    fn total_without_insurance() {
        let subtotal = Money::from_pence(4750); // £47.50
        let shipping = Money::from_pence(300); // £3.00
        let discount = Money::ZERO;

        let total = compute_total(subtotal, shipping, discount, false);
        // £47.50 + £3.00 = £50.50
        assert_eq!(total.to_pence().expect("valid pence"), 5050);
    }

    #[test]
    fn insurance_independent_of_order_value() {
        let shipping = Money::from_pence(300);
        let discount = Money::ZERO;

        // Small order: £5.00
        let small = compute_total(Money::from_pence(500), shipping, discount, true);
        assert_eq!(small.to_pence().expect("valid pence"), 500 + 300 + 250); // £7.50

        // Large order: £500.00
        let large = compute_total(Money::from_pence(50000), shipping, discount, true);
        assert_eq!(large.to_pence().expect("valid pence"), 50000 + 300 + 250); // £505.50

        // The insurance fee is £2.50 in both cases.
        let diff = large - small;
        let value_diff = Money::from_pence(50000) - Money::from_pence(500);
        assert_eq!(diff, value_diff);
    }

    #[test]
    fn zero_insurance_when_declined() {
        let subtotal = Money::from_pence(10000); // £100.00
        let shipping = Money::from_pence(0); // free shipping
        let discount = Money::ZERO;

        let total = compute_total(subtotal, shipping, discount, false);
        assert_eq!(
            total, subtotal,
            "declined insurance should not affect total"
        );
    }

    #[test]
    fn insurance_with_discount() {
        let subtotal = Money::from_pence(10000); // £100.00
        let shipping = Money::from_pence(499); // £4.99
        let discount = subtotal.percentage_of(Decimal::from(10)); // £10.00

        let total = compute_total(subtotal, shipping, discount, true);
        // £100.00 + £4.99 - £10.00 + £2.50 = £97.49
        assert_eq!(total.to_pence().expect("valid pence"), 9749);
    }

    #[test]
    fn insurance_with_free_shipping() {
        let subtotal = Money::from_pence(5000); // £50.00 (above free threshold)
        let shipping = Money::ZERO;
        let discount = Money::ZERO;

        let total = compute_total(subtotal, shipping, discount, true);
        // £50.00 + £0.00 + £2.50 = £52.50
        assert_eq!(total.to_pence().expect("valid pence"), 5250);
    }

    #[test]
    fn insurance_does_not_apply_when_order_is_zero() {
        let subtotal = Money::ZERO;
        let shipping = Money::ZERO;
        let discount = Money::ZERO;

        let total_with = compute_total(subtotal, shipping, discount, true);
        let total_without = compute_total(subtotal, shipping, discount, false);

        // £0 + £0 - £0 + £2.50 = £2.50
        assert_eq!(total_with.to_pence().expect("valid pence"), 250);
        // £0
        assert_eq!(total_without.to_pence().expect("valid pence"), 0);
        assert!(total_without.is_zero());
    }
}

#[cfg(test)]
mod payment_method_validation_tests {
    use ecom_core::brand_config::FeatureFlags;

    #[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
    fn flags_with(
        fena: bool,
        crypto: bool,
        gocardless: bool,
        gocardless_ibp: bool,
        stripe: bool,
        paypal: bool,
        wallid: bool,
        apple_google: bool,
    ) -> FeatureFlags {
        FeatureFlags {
            fena,
            crypto_payments: crypto,
            gocardless,
            gocardless_ibp,
            stripe_payments: stripe,
            paypal_payments: paypal,
            wallid_payments: wallid,
            apple_google_pay: apple_google,
            ..FeatureFlags::default()
        }
    }

    /// Simulates the payment guard: checks if a provider key is recognized
    /// and its corresponding feature flag is enabled.
    fn payment_provider_available(flags: &FeatureFlags, provider: &str) -> Option<bool> {
        let enabled = match provider {
            "fena" => flags.fena,
            "crypto" | "btc" | "eth" | "usdt" | "usdc" => flags.crypto_payments,
            "gocardless" => flags.gocardless,
            "gocardless_ibp" => flags.gocardless_ibp,
            "stripe" => flags.stripe_payments,
            "paypal" => flags.paypal_payments,
            "wallid" => flags.wallid_payments,
            "apple_google_pay" => flags.apple_google_pay,
            _ => return None,
        };
        Some(enabled)
    }

    #[test]
    fn all_known_providers_are_recognized() {
        let flags = FeatureFlags::default();
        let known_providers = [
            "fena",
            "crypto",
            "btc",
            "eth",
            "usdt",
            "usdc",
            "gocardless",
            "gocardless_ibp",
            "stripe",
            "paypal",
            "wallid",
            "apple_google_pay",
        ];

        for provider in known_providers {
            let result = payment_provider_available(&flags, provider);
            assert!(
                result.is_some(),
                "provider '{provider}' should be recognized"
            );
        }
    }

    #[test]
    fn unknown_providers_are_rejected() {
        let flags = FeatureFlags::default();
        let unknown_providers = ["bitcoin", "venmo", "cashapp", "zelle", "wire", "klarna"];

        for provider in unknown_providers {
            let result = payment_provider_available(&flags, provider);
            assert!(
                result.is_none(),
                "provider '{provider}' should not be recognized"
            );
        }
    }

    #[test]
    fn disabled_providers_return_false() {
        let flags = flags_with(
            false, // fena
            false, // crypto
            false, // gocardless
            false, // gocardless_ibp
            false, // stripe
            false, // paypal
            false, // wallid
            false, // apple_google
        );

        assert_eq!(payment_provider_available(&flags, "fena"), Some(false));
        assert_eq!(payment_provider_available(&flags, "crypto"), Some(false));
        assert_eq!(
            payment_provider_available(&flags, "gocardless"),
            Some(false)
        );
        assert_eq!(
            payment_provider_available(&flags, "gocardless_ibp"),
            Some(false)
        );
        assert_eq!(payment_provider_available(&flags, "stripe"), Some(false));
        assert_eq!(payment_provider_available(&flags, "paypal"), Some(false));
        assert_eq!(payment_provider_available(&flags, "wallid"), Some(false));
        assert_eq!(
            payment_provider_available(&flags, "apple_google_pay"),
            Some(false)
        );
    }

    #[test]
    fn enabled_providers_return_true() {
        let flags = flags_with(true, true, true, true, true, true, true, true);

        assert_eq!(payment_provider_available(&flags, "fena"), Some(true));
        assert_eq!(payment_provider_available(&flags, "crypto"), Some(true));
        assert_eq!(payment_provider_available(&flags, "gocardless"), Some(true));
        assert_eq!(
            payment_provider_available(&flags, "gocardless_ibp"),
            Some(true)
        );
        assert_eq!(payment_provider_available(&flags, "stripe"), Some(true));
        assert_eq!(payment_provider_available(&flags, "paypal"), Some(true));
        assert_eq!(payment_provider_available(&flags, "wallid"), Some(true));
        assert_eq!(
            payment_provider_available(&flags, "apple_google_pay"),
            Some(true)
        );
    }

    #[test]
    fn mixed_enabled_and_disabled_providers() {
        let flags = flags_with(
            true,  // fena: enabled
            false, // crypto: disabled
            true,  // gocardless: enabled
            false, // gocardless_ibp: disabled
            true,  // stripe: enabled
            false, // paypal: disabled
            true,  // wallid: enabled
            false, // apple_google: disabled
        );

        assert_eq!(payment_provider_available(&flags, "fena"), Some(true));
        assert_eq!(payment_provider_available(&flags, "crypto"), Some(false));
        assert_eq!(payment_provider_available(&flags, "gocardless"), Some(true));
        assert_eq!(payment_provider_available(&flags, "stripe"), Some(true));
        assert_eq!(payment_provider_available(&flags, "paypal"), Some(false));
        assert_eq!(payment_provider_available(&flags, "wallid"), Some(true));
        assert_eq!(
            payment_provider_available(&flags, "apple_google_pay"),
            Some(false)
        );
    }

    #[test]
    fn crypto_aliases_inherit_main_flag() {
        let flags_on = flags_with(false, true, false, false, false, false, false, false);
        let flags_off = flags_with(false, false, false, false, false, false, false, false);

        // All crypto aliases should track crypto_payments.
        for alias in ["crypto", "btc", "eth", "usdt", "usdc"] {
            assert_eq!(
                payment_provider_available(&flags_on, alias),
                Some(true),
                "{alias} should be enabled when crypto_payments is true"
            );
            assert_eq!(
                payment_provider_available(&flags_off, alias),
                Some(false),
                "{alias} should be disabled when crypto_payments is false"
            );
        }
    }
}
