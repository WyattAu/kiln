//! Vendor entities and catalog partitioning.

use chrono::{DateTime, Utc};
use uuid::Uuid;

/// Lifecycle of an onboarded vendor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VendorStatus {
    /// Signed up, catalog not yet live.
    Onboarding,
    /// Selling.
    Active,
    /// Temporarily hidden (menu issue, payment hold).
    Suspended,
    /// Off-boarded; historical data retained.
    Closed,
}

impl VendorStatus {
    /// Wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Onboarding => "onboarding",
            Self::Active => "active",
            Self::Suspended => "suspended",
            Self::Closed => "closed",
        }
    }

    /// Whether the vendor's catalog is publicly listable.
    #[must_use]
    pub const fn is_listable(self) -> bool {
        matches!(self, Self::Active)
    }
}

/// A marketplace vendor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vendor {
    /// Vendor id.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Commission rate as a percentage (0..=100).
    pub commission_percent: rust_decimal::Decimal,
    /// Lifecycle status.
    pub status: VendorStatus,
    /// Onboarding time.
    pub created_at: DateTime<Utc>,
}

/// Associates a product variant with a vendor (catalog partitioning).
///
/// One variant belongs to at most one vendor per deployment; variants
/// without an association are first-party (operator-owned).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorProduct {
    /// The product variant.
    pub variant_id: Uuid,
    /// Owning vendor.
    pub vendor_id: Uuid,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_active_vendors_are_listable() {
        assert!(VendorStatus::Active.is_listable());
        assert!(!VendorStatus::Onboarding.is_listable());
        assert!(!VendorStatus::Suspended.is_listable());
        assert!(!VendorStatus::Closed.is_listable());
    }

    #[test]
    fn status_strings_are_stable() {
        assert_eq!(VendorStatus::Onboarding.as_str(), "onboarding");
        assert_eq!(VendorStatus::Suspended.as_str(), "suspended");
    }
}
