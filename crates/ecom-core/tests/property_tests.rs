//! Property-based tests for financial calculations and domain invariants.

use ecom_core::OrderStatus;
use ecom_core::money::Money;
use proptest::prelude::*;
use proptest::sample::select;
use rust_decimal::Decimal;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn money_addition_commutative(a in 0i64..1_000_000, b in 0i64..1_000_000) {
        let ma = Money::from_pence(a);
        let mb = Money::from_pence(b);
        prop_assert_eq!(ma + mb, mb + ma);
    }

    #[test]
    fn money_zero_identity(a in 0i64..1_000_000) {
        let m = Money::from_pence(a);
        prop_assert_eq!(m + Money::ZERO, m);
    }

    #[test]
    fn money_to_pence_roundtrips(pence in 0i64..1_000_000_000) {
        let m = Money::from_pence(pence);
        prop_assert_eq!(m.to_pence().expect("valid pence"), pence);
    }

    #[test]
    fn discount_never_exceeds_subtotal(
        subtotal_pence in 0u64..1_000_000,
        discount_percent in 0u8..=100,
    ) {
        let subtotal = Money::from_pence(subtotal_pence.cast_signed());
        let discount = subtotal.percentage_of(Decimal::from(discount_percent));
        prop_assert!(discount <= subtotal);
    }

    #[test]
    fn hundred_percent_discount_equals_subtotal(subtotal_pence in 1u64..1_000_000) {
        let subtotal = Money::from_pence(subtotal_pence.cast_signed());
        let discount = subtotal.percentage_of(Decimal::from(100));
        prop_assert_eq!(discount, subtotal);
    }

    #[test]
    fn promo_discount_never_negative(
        subtotal_pence in 0u64..1_000_000,
        percent in 0u8..=100,
    ) {
        let subtotal = Money::from_pence(subtotal_pence.cast_signed());
        let discount = subtotal.percentage_of(Decimal::from(percent));
        prop_assert!(!discount.is_negative());
    }

    #[test]
    fn total_always_exceeds_subtotal(
        subtotal_pence in 0u64..100_000,
        shipping_pence in 0u64..1000,
    ) {
        let subtotal = Money::from_pence(subtotal_pence.cast_signed());
        let shipping = Money::from_pence(shipping_pence.cast_signed());
        let total = subtotal + shipping;
        prop_assert!(total >= subtotal);
    }

    #[test]
    fn final_states_block_transitions(
        status in select(vec![OrderStatus::Cancelled, OrderStatus::Refunded]),
        target in select(vec![
            OrderStatus::PendingPayment, OrderStatus::Paid,
            OrderStatus::Shipped, OrderStatus::Delivered,
        ]),
    ) {
        let result: Result<OrderStatus, _> = status.transition_to(target);
        prop_assert!(result.is_err());
    }

    #[test]
    fn cancelled_blocks_all(
        target in select(vec![
            OrderStatus::PendingPayment, OrderStatus::Paid,
            OrderStatus::Processing, OrderStatus::Shipped,
            OrderStatus::Delivered, OrderStatus::Refunded,
            OrderStatus::UnderReview,
        ]),
    ) {
        let result: Result<OrderStatus, _> = OrderStatus::Cancelled.transition_to(target);
        prop_assert!(result.is_err());
    }

    #[test]
    fn refunded_blocks_all(
        target in select(vec![
            OrderStatus::PendingPayment, OrderStatus::Paid,
            OrderStatus::Processing, OrderStatus::Shipped,
            OrderStatus::Delivered, OrderStatus::Cancelled,
            OrderStatus::UnderReview,
        ]),
    ) {
        let result: Result<OrderStatus, _> = OrderStatus::Refunded.transition_to(target);
        prop_assert!(result.is_err());
    }
}
