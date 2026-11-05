//! Type-safe entity identifier newtypes.
//!
//! Each entity has its own ID type wrapping [`uuid::Uuid`]. This prevents
//! accidentally passing a `PaymentId` where an `OrderId` is expected — the
//! compiler catches the mismatch at the call site.
//!
//! All newtypes are:
//! - `#[sqlx(transparent)]` — maps directly to `uuid` in `PostgreSQL`, no migration
//! - `Serialize`/`Deserialize` — serializes as a plain UUID string in JSON
//! - `From<Uuid>` / `From<XxxId>` — ergonomic construction and extraction
//! - `FromStr` — parses UUID strings for HTTP path parameters

use serde::{Deserialize, Serialize};
use sqlx::Type;
use uuid::Uuid;

/// Generates a newtype wrapper around `Uuid` for a specific entity.
///
/// Unified on the estate's `typedids::TypedId` derive (0.1.x): the derive
/// emits `parse`/`nil`/`is_nil`/`Display`/`From<Uuid>`/`Into<Uuid>`/`as_uuid`;
/// this macro keeps the engine's ID-version policy (`new()` random v4),
/// `sqlx` transparent mapping, serde, ordering, `Default`, and `FromStr`
/// for HTTP path extraction. `#[id(new = false)]` suppresses the derive's
/// constructor so the engine's random generator owns the name.
macro_rules! define_id {
    ($name:ident, $entity:literal) => {
        #[doc = concat!("Type-safe identifier for a ", $entity, ".")]
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            Hash,
            PartialOrd,
            Ord,
            Serialize,
            Deserialize,
            Type,
            typedids::TypedId,
        )]
        #[sqlx(transparent)]
        #[id(new = false)]
        pub struct $name(pub Uuid);

        impl $name {
            /// Generate a new random ID.
            #[must_use]
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }

            /// Wrap an existing [`Uuid`].
            #[must_use]
            pub const fn from_uuid(u: Uuid) -> Self {
                Self(u)
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl std::str::FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Ok(Self(Uuid::parse_str(s)?))
            }
        }

        impl From<&$name> for Uuid {
            fn from(id: &$name) -> Self {
                id.0
            }
        }
    };
}

define_id!(OrderId, "order");
define_id!(PaymentId, "payment");
define_id!(ProductId, "product");
define_id!(VariantId, "product variant");
define_id!(BatchId, "batch");
define_id!(SubscriptionId, "subscription");
define_id!(UserId, "user");
define_id!(ReviewId, "review");
define_id!(BlogPostId, "blog post");
define_id!(AddressId, "address");
define_id!(ShipmentId, "shipment");
define_id!(PromoCodeId, "promo code");
define_id!(TaxRateId, "tax rate");
define_id!(RefundId, "refund");
define_id!(PurchaseOrderId, "purchase order");
define_id!(WishlistId, "wishlist item");
define_id!(FraudScoreId, "fraud score");
define_id!(LoyaltyAccountId, "loyalty account");
define_id!(LoyaltyTxId, "loyalty transaction");
define_id!(StripePaymentId, "Stripe payment");
define_id!(PayPalPaymentId, "PayPal payment");
define_id!(BacsDdMandateId, "Bacs DD mandate");
define_id!(BacsDdPaymentId, "Bacs DD payment");
define_id!(FeatureOverrideId, "feature override");
define_id!(CustomerGroupId, "customer group");
define_id!(TierPricingId, "tier pricing rule");
define_id!(NotificationPrefsId, "notification preferences");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_id_and_payment_id_are_distinct_types() {
        let order = OrderId::new();
        let payment = PaymentId::new();

        // This would not compile if they were the same type:
        let _: OrderId = order;
        let _: PaymentId = payment;

        // But they both contain a Uuid:
        assert_eq!(order.as_uuid(), Uuid::from(order));
    }

    #[test]
    fn ids_parse_from_str() {
        use std::str::FromStr;
        let uuid_str = "550e8400-e29b-41d4-a716-446655440000";
        let id = OrderId::from_str(uuid_str).unwrap();
        assert_eq!(id.as_uuid().to_string(), uuid_str);
    }

    #[test]
    fn ids_display_as_uuid() {
        let id = ProductId::new();
        let display = format!("{id}");
        assert_eq!(display, id.as_uuid().to_string());
    }

    #[test]
    fn ids_are_copy() {
        let id = VariantId::new();
        let copied = id;
        assert_eq!(id, copied);
    }

    #[test]
    fn ids_are_hashable() {
        use std::collections::HashSet;
        let mut set = HashSet::new();
        set.insert(OrderId::new());
        set.insert(OrderId::new());
        assert_eq!(set.len(), 2);
    }
}
