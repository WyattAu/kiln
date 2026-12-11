//! Dispatch assignment state machine.
//!
//! Transitions are claimed with compare-and-set SQL (see
//! [`crate::schema::claim_assignment`]) — the same discipline as the
//! payment pipeline's `mark_paid_if_unpaid`: exactly one racing caller
//! performs each transition, and losers see zero rows affected.

use chrono::{DateTime, Utc};
use uuid::Uuid;

/// Lifecycle of a dispatch assignment (order → rider).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssignmentStatus {
    /// Created, awaiting a rider (auto-assignment or acceptance).
    Offered,
    /// A rider claimed the delivery.
    Accepted,
    /// Order collected from the venue; rider en route.
    PickedUp,
    /// Handed to the customer (or deposited in a locker).
    Delivered,
    /// Cancelled before delivery (refund/venue flows continue).
    Cancelled,
    /// Terminally failed (rider incident, address unreachable).
    Failed,
}

impl AssignmentStatus {
    /// The status as stored in the `status` column.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Offered => "offered",
            Self::Accepted => "accepted",
            Self::PickedUp => "picked_up",
            Self::Delivered => "delivered",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    /// Whether the terminal side of the lifecycle has been reached
    /// (no further transitions, offered-requeue sweeps skip these).
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Delivered | Self::Cancelled | Self::Failed)
    }

    /// The single valid predecessor for this status (the CAS `WHERE`
    /// clause). `None` for the initial status.
    #[must_use]
    pub const fn predecessor(self) -> Option<Self> {
        match self {
            Self::Offered => None,
            Self::Accepted => Some(Self::Offered),
            Self::PickedUp | Self::Failed => Some(Self::Accepted),
            Self::Delivered | Self::Cancelled => Some(Self::PickedUp),
        }
    }
}

/// A dispatch assignment row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchAssignment {
    /// Assignment id (UUID v7).
    pub id: Uuid,
    /// The order being delivered.
    pub order_id: Uuid,
    /// Assigned rider, once claimed.
    pub rider_id: Option<Uuid>,
    /// Current status.
    pub status: AssignmentStatus,
    /// When the assignment was offered.
    pub offered_at: DateTime<Utc>,
    /// When a rider accepted.
    pub accepted_at: Option<DateTime<Utc>>,
    /// When the order was collected.
    pub picked_up_at: Option<DateTime<Utc>>,
    /// When delivered.
    pub delivered_at: Option<DateTime<Utc>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_non_initial_status_has_a_predecessor() {
        for status in [
            AssignmentStatus::Offered,
            AssignmentStatus::Accepted,
            AssignmentStatus::PickedUp,
            AssignmentStatus::Delivered,
            AssignmentStatus::Cancelled,
            AssignmentStatus::Failed,
        ] {
            if status == AssignmentStatus::Offered {
                assert!(status.predecessor().is_none());
            } else {
                assert!(
                    status.predecessor().is_some(),
                    "{status:?} must have a CAS predecessor"
                );
            }
        }
    }

    #[test]
    fn terminal_statuses_are_recognised() {
        assert!(AssignmentStatus::Delivered.is_terminal());
        assert!(AssignmentStatus::Cancelled.is_terminal());
        assert!(AssignmentStatus::Failed.is_terminal());
        assert!(!AssignmentStatus::Offered.is_terminal());
        assert!(!AssignmentStatus::Accepted.is_terminal());
        assert!(!AssignmentStatus::PickedUp.is_terminal());
    }

    #[test]
    fn status_strings_are_stable_wire_format() {
        assert_eq!(AssignmentStatus::Offered.as_str(), "offered");
        assert_eq!(AssignmentStatus::PickedUp.as_str(), "picked_up");
    }
}
