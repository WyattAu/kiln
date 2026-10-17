//! Type-safe order status enum with validated state transitions.
//!
//! Replaces raw `String` status comparisons with a compile-time-checked
//! state machine. Makes invalid transitions unrepresentable.

use serde::{Deserialize, Serialize};

/// The lifecycle state of an order.
///
/// Stored in `PostgreSQL` as `order_status` enum type.
/// Transitions are validated via [`OrderStatus::transition_to`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "order_status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum OrderStatus {
    /// Awaiting payment from the customer.
    PendingPayment,
    /// Payment confirmed; ready for fulfillment.
    Paid,
    /// Being prepared for shipment.
    Processing,
    /// Handed to carrier; tracking number assigned.
    Shipped,
    /// Delivered to customer.
    Delivered,
    /// Cancelled by customer or admin.
    Cancelled,
    /// Refund issued (partial or full).
    Refunded,
    /// Flagged by fraud detection; awaiting admin review.
    UnderReview,
    /// Prepared and awaiting customer pickup (collection fulfilment).
    ReadyForCollection,
    /// Picked up by the customer (collection fulfilment terminal).
    Collected,
}

/// Error returned when an illegal status transition is attempted.
#[derive(Debug, thiserror::Error)]
#[error("illegal order status transition: {from:?} -> {to:?}")]
pub struct TransitionError {
    /// The status the order was in before the attempted transition.
    pub from: OrderStatus,
    /// The status that was attempted.
    pub to: OrderStatus,
}

impl OrderStatus {
    /// The string bridge: `status::text` from the database to the enum.
    ///
    /// Returns `None` for strings the Postgres `order_status` enum does
    /// not contain — callers skip rather than guess (same discipline as
    /// `payment_lifecycle::Status::parse`).
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending_payment" => Some(Self::PendingPayment),
            "paid" => Some(Self::Paid),
            "processing" => Some(Self::Processing),
            "shipped" => Some(Self::Shipped),
            "delivered" => Some(Self::Delivered),
            "cancelled" => Some(Self::Cancelled),
            "refunded" => Some(Self::Refunded),
            "under_review" => Some(Self::UnderReview),
            "ready_for_collection" => Some(Self::ReadyForCollection),
            "collected" => Some(Self::Collected),
            _ => None,
        }
    }

    /// Attempt a state transition. Returns the new status if valid.
    ///
    /// # Errors
    ///
    /// Returns [`TransitionError`] if the transition is not allowed
    /// by the order lifecycle rules.
    #[must_use = "the returned status must be used to update the order"]
    pub const fn transition_to(self, to: Self) -> Result<Self, TransitionError> {
        #[allow(clippy::unnested_or_patterns)] // transition table reads better flat
        let allowed = matches!(
            (self, to),
            (
                Self::PendingPayment,
                Self::Paid | Self::Cancelled | Self::UnderReview
            ) | (Self::UnderReview, Self::Paid | Self::Cancelled) // clippy::unnested_or_patterns: keep readable
                | (
                    Self::Paid,
                    Self::Processing
                        | Self::Shipped
                        | Self::Refunded
                        | Self::Cancelled
                        | Self::ReadyForCollection
                )
                | (
                    Self::Processing,
                    Self::Shipped
                        | Self::Cancelled
                        | Self::Refunded
                        | Self::ReadyForCollection
                )
                | (Self::Shipped, Self::Delivered | Self::Refunded)
                | (Self::Delivered, Self::Refunded)
                | (
                    Self::ReadyForCollection,
                    Self::Collected
                        | Self::Delivered
                        | Self::Cancelled
                        | Self::Refunded
                )
                | (Self::Collected, Self::Refunded)
        );
        if allowed {
            Ok(to)
        } else {
            Err(TransitionError { from: self, to })
        }
    }

    /// Can this order accept a payment?
    #[must_use]
    pub const fn can_accept_payment(self) -> bool {
        matches!(self, Self::PendingPayment)
    }

    /// Can this order be refunded?
    ///
    /// `Processing` is refundable: the money is captured and the
    /// customer's claim does not depend on shipment. (The refunds route
    /// historically allowed exactly this while this predicate omitted it —
    /// a live predicate/route divergence, resolved in favor of the route:
    /// kitchen time does not make captured money non-refundable.)
    #[must_use]
    pub const fn can_refund(self) -> bool {
        matches!(
            self,
            Self::Paid
                | Self::Processing
                | Self::Shipped
                | Self::Delivered
                | Self::Collected
                | Self::ReadyForCollection
        )
    }

    /// Can this order be cancelled?
    #[must_use]
    pub const fn can_cancel(self) -> bool {
        matches!(
            self,
            Self::PendingPayment
                | Self::Paid
                | Self::Processing
                | Self::UnderReview
                | Self::ReadyForCollection
        )
    }

    /// Is this order in a "final" state (no further transitions possible)?
    #[must_use]
    pub const fn is_final(self) -> bool {
        matches!(self, Self::Cancelled | Self::Refunded)
    }

    /// Serialize as the `snake_case` string used in the database.
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::PendingPayment => "pending_payment",
            Self::Paid => "paid",
            Self::Processing => "processing",
            Self::Shipped => "shipped",
            Self::Delivered => "delivered",
            Self::Cancelled => "cancelled",
            Self::Refunded => "refunded",
            Self::UnderReview => "under_review",
            Self::ReadyForCollection => "ready_for_collection",
            Self::Collected => "collected",
        }
    }
}

impl std::fmt::Display for OrderStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_db_str())
    }
}

impl std::str::FromStr for OrderStatus {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending_payment" => Ok(Self::PendingPayment),
            "paid" => Ok(Self::Paid),
            "processing" => Ok(Self::Processing),
            "shipped" => Ok(Self::Shipped),
            "delivered" => Ok(Self::Delivered),
            "cancelled" => Ok(Self::Cancelled),
            "refunded" => Ok(Self::Refunded),
            "under_review" => Ok(Self::UnderReview),
            "ready_for_collection" => Ok(Self::ReadyForCollection),
            "collected" => Ok(Self::Collected),
            other => Err(format!("unknown order status: {other}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OrderStatus;

    #[test]
    fn ready_for_collection_can_transition_to_delivered() {
        // Dispatch orders: the rider's delivery closes the order
        // without passing through a collection step.
        assert!(
            OrderStatus::ReadyForCollection
                .transition_to(OrderStatus::Delivered)
                .is_ok()
        );
    }

    #[test]
    fn valid_transitions() {
        assert!(
            OrderStatus::PendingPayment
                .transition_to(OrderStatus::Paid)
                .is_ok()
        );
        // Collection fulfilment ladder (ecom-fulfilment carve-out).
        assert!(
            OrderStatus::Paid
                .transition_to(OrderStatus::ReadyForCollection)
                .is_ok()
        );
        assert!(
            OrderStatus::Processing
                .transition_to(OrderStatus::ReadyForCollection)
                .is_ok()
        );
        assert!(
            OrderStatus::ReadyForCollection
                .transition_to(OrderStatus::Collected)
                .is_ok()
        );
        assert!(
            OrderStatus::ReadyForCollection
                .transition_to(OrderStatus::Cancelled)
                .is_ok()
        );
        assert!(
            OrderStatus::Collected
                .transition_to(OrderStatus::Refunded)
                .is_ok()
        );
        assert!(
            OrderStatus::Paid
                .transition_to(OrderStatus::Processing)
                .is_ok()
        );
        assert!(
            OrderStatus::Processing
                .transition_to(OrderStatus::Shipped)
                .is_ok()
        );
        assert!(
            OrderStatus::Shipped
                .transition_to(OrderStatus::Delivered)
                .is_ok()
        );
        assert!(
            OrderStatus::Paid
                .transition_to(OrderStatus::Refunded)
                .is_ok()
        );
    }

    #[test]
    fn invalid_transitions() {
        assert!(
            OrderStatus::Delivered
                .transition_to(OrderStatus::PendingPayment)
                .is_err()
        );
        assert!(
            OrderStatus::Cancelled
                .transition_to(OrderStatus::Paid)
                .is_err()
        );
        assert!(
            OrderStatus::Refunded
                .transition_to(OrderStatus::Shipped)
                .is_err()
        );
        assert!(
            OrderStatus::Shipped
                .transition_to(OrderStatus::PendingPayment)
                .is_err()
        );
    }

    #[test]
    fn can_accept_payment_only_when_pending() {
        assert!(OrderStatus::PendingPayment.can_accept_payment());
        assert!(!OrderStatus::Paid.can_accept_payment());
        assert!(!OrderStatus::Shipped.can_accept_payment());
    }

    #[test]
    fn can_refund_after_payment() {
        assert!(!OrderStatus::PendingPayment.can_refund());
        assert!(OrderStatus::Paid.can_refund());
        assert!(OrderStatus::Shipped.can_refund());
        assert!(OrderStatus::Delivered.can_refund());
        assert!(!OrderStatus::Cancelled.can_refund());
    }

    #[test]
    fn collection_invalid_transitions() {
        // Cannot collect without readiness; collected is terminal-ish.
        assert!(
            OrderStatus::Paid
                .transition_to(OrderStatus::Collected)
                .is_err()
        );
        assert!(
            OrderStatus::Collected
                .transition_to(OrderStatus::Shipped)
                .is_err()
        );
        assert!(
            OrderStatus::Shipped
                .transition_to(OrderStatus::ReadyForCollection)
                .is_err()
        );
        // Collected orders are refundable (parity with delivered).
        assert!(OrderStatus::Collected.can_refund());
        // Ready orders are cancellable.
        assert!(OrderStatus::ReadyForCollection.can_cancel());
    }

    #[test]
    fn final_states() {
        assert!(OrderStatus::Cancelled.is_final());
        assert!(OrderStatus::Refunded.is_final());
        assert!(!OrderStatus::Delivered.is_final());
    }

    #[test]
    fn under_review_can_resolve() {
        assert!(
            OrderStatus::UnderReview
                .transition_to(OrderStatus::Paid)
                .is_ok()
        );
        assert!(
            OrderStatus::UnderReview
                .transition_to(OrderStatus::Cancelled)
                .is_ok()
        );
        assert!(
            OrderStatus::UnderReview
                .transition_to(OrderStatus::Shipped)
                .is_err()
        );
    }

    #[test]
    fn db_str_roundtrip() {
        for status in [
            OrderStatus::PendingPayment,
            OrderStatus::Paid,
            OrderStatus::Shipped,
            OrderStatus::Delivered,
            OrderStatus::Cancelled,
            OrderStatus::Refunded,
        ] {
            let s = status.as_db_str();
            let parsed: OrderStatus = s.parse().unwrap();
            assert_eq!(status, parsed);
        }
    }
}
