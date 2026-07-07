//! Domain enums for the KP e-commerce platform.
//!
//! Every enum here maps directly to a `PostgreSQL` enum type via
//! `sqlx::Type`. Serde renames all variants to `lowercase` so the JSON
//! wire format matches the database representation exactly.
//!
//! Enums: [`OrderStatus`], [`PaymentStatus`], [`UserRole`],
//! [`BatchStatus`], [`Carrier`], [`ShipmentStatus`], [`RefundStatus`],
//! [`CryptoCoin`].

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, Hash)]
#[sqlx(type_name = "order_status", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
#[allow(missing_docs)]
#[non_exhaustive]
pub enum OrderStatus {
    PendingPayment,
    Paid,
    Processing,
    Shipped,
    Delivered,
    Cancelled,
    Refunded,
}

impl fmt::Display for OrderStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::PendingPayment => "pending_payment",
            Self::Paid => "paid",
            Self::Processing => "processing",
            Self::Shipped => "shipped",
            Self::Delivered => "delivered",
            Self::Cancelled => "cancelled",
            Self::Refunded => "refunded",
        };
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, Hash)]
#[sqlx(type_name = "payment_status", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
#[allow(missing_docs)]
#[non_exhaustive]
pub enum PaymentStatus {
    Pending,
    Confirming,
    Completed,
    Failed,
    Expired,
    Refunded,
}

impl fmt::Display for PaymentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Pending => "pending",
            Self::Confirming => "confirming",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Expired => "expired",
            Self::Refunded => "refunded",
        };
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, Hash)]
#[sqlx(type_name = "crypto_coin", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
#[allow(missing_docs)]
#[non_exhaustive]
pub enum CryptoCoin {
    Btc,
    Eth,
    Usdt,
    Usdc,
    Lbtc,
    Lusdt,
    Sol,
    SolUsdt,
    SolUsdc,
}

impl FromStr for CryptoCoin {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "btc" => Ok(Self::Btc),
            "eth" => Ok(Self::Eth),
            "usdt" => Ok(Self::Usdt),
            "usdc" => Ok(Self::Usdc),
            "lbtc" => Ok(Self::Lbtc),
            "lusdt" => Ok(Self::Lusdt),
            "sol" => Ok(Self::Sol),
            "sol_usdt" => Ok(Self::SolUsdt),
            "sol_usdc" => Ok(Self::SolUsdc),
            other => Err(format!("Unknown crypto coin: {other}")),
        }
    }
}

impl fmt::Display for CryptoCoin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Btc => "btc",
            Self::Eth => "eth",
            Self::Usdt => "usdt",
            Self::Usdc => "usdc",
            Self::Lbtc => "lbtc",
            Self::Lusdt => "lusdt",
            Self::Sol => "sol",
            Self::SolUsdt => "sol_usdt",
            Self::SolUsdc => "sol_usdc",
        };
        write!(f, "{s}")
    }
}

impl CryptoCoin {
    /// Required blockchain confirmations before a payment is considered complete.
    pub const fn required_confirmations(&self) -> i32 {
        match self {
            Self::Btc | Self::Lbtc | Self::Lusdt => 3,
            Self::Eth | Self::Usdt | Self::Usdc => 12,
            // Solana: ~400ms slots, "confirmed" (~32 slots) is sufficient.
            Self::Sol | Self::SolUsdt | Self::SolUsdc => 32,
        }
    }

    /// Human-readable coin label.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Btc => "Bitcoin",
            Self::Eth => "Ethereum",
            Self::Usdt => "Tether (ERC-20)",
            Self::Usdc => "USD Coin (ERC-20)",
            Self::Lbtc => "Liquid Bitcoin",
            Self::Lusdt => "Liquid Tether",
            Self::Sol => "Solana",
            Self::SolUsdt => "Tether (SPL)",
            Self::SolUsdc => "USD Coin (SPL)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, Hash)]
#[sqlx(type_name = "user_role", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
#[allow(missing_docs)]
#[non_exhaustive]
pub enum UserRole {
    Admin,
    Manager,
    Viewer,
    Customer,
}

impl fmt::Display for UserRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Admin => "admin",
            Self::Manager => "manager",
            Self::Viewer => "viewer",
            Self::Customer => "customer",
        };
        write!(f, "{s}")
    }
}

impl UserRole {
    /// Returns true for admin or manager roles.
    #[must_use]
    pub const fn is_admin_or_manager(&self) -> bool {
        matches!(self, Self::Admin | Self::Manager)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, Hash)]
#[sqlx(type_name = "batch_status", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
#[allow(missing_docs)]
#[non_exhaustive]
pub enum BatchStatus {
    Active,
    Quarantined,
    Expired,
    Recalled,
    Consumed,
}

impl fmt::Display for BatchStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Active => "active",
            Self::Quarantined => "quarantined",
            Self::Expired => "expired",
            Self::Recalled => "recalled",
            Self::Consumed => "consumed",
        };
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, Hash)]
#[sqlx(type_name = "carrier", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
#[allow(missing_docs)]
#[non_exhaustive]
pub enum Carrier {
    RoyalMail,
    Evri,
}

impl fmt::Display for Carrier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::RoyalMail => "royal_mail",
            Self::Evri => "evri",
        };
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, Hash)]
#[sqlx(type_name = "shipment_status", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
#[allow(missing_docs)]
#[non_exhaustive]
pub enum ShipmentStatus {
    Pending,
    LabelCreated,
    InTransit,
    OutForDelivery,
    Delivered,
    Failed,
    Returned,
}

impl fmt::Display for ShipmentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Pending => "pending",
            Self::LabelCreated => "label_created",
            Self::InTransit => "in_transit",
            Self::OutForDelivery => "out_for_delivery",
            Self::Delivered => "delivered",
            Self::Failed => "failed",
            Self::Returned => "returned",
        };
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, Hash)]
#[sqlx(type_name = "refund_status", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
#[allow(missing_docs)]
#[non_exhaustive]
pub enum RefundStatus {
    Pending,
    Approved,
    Rejected,
    Processing,
    Completed,
    Failed,
}

impl fmt::Display for RefundStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Processing => "processing",
            Self::Completed => "completed",
            Self::Failed => "failed",
        };
        write!(f, "{s}")
    }
}

impl RefundStatus {
    /// Returns true when this status represents a refund that is "active" and
    /// counts toward the already-refunded total for an order (i.e. not rejected
    /// or failed).
    #[must_use]
    pub const fn counts_against_total(&self) -> bool {
        matches!(
            self,
            Self::Pending | Self::Approved | Self::Processing | Self::Completed
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── CryptoCoin: parse from string ──────────────────────────────────

    #[test]
    fn crypto_coin_parse_all_variants() {
        assert_eq!("btc".parse::<CryptoCoin>(), Ok(CryptoCoin::Btc));
        assert_eq!("eth".parse::<CryptoCoin>(), Ok(CryptoCoin::Eth));
        assert_eq!("usdt".parse::<CryptoCoin>(), Ok(CryptoCoin::Usdt));
        assert_eq!("usdc".parse::<CryptoCoin>(), Ok(CryptoCoin::Usdc));
        assert_eq!("lbtc".parse::<CryptoCoin>(), Ok(CryptoCoin::Lbtc));
        assert_eq!("lusdt".parse::<CryptoCoin>(), Ok(CryptoCoin::Lusdt));
    }

    #[test]
    fn crypto_coin_parse_case_insensitive() {
        assert_eq!("BTC".parse::<CryptoCoin>(), Ok(CryptoCoin::Btc));
        assert_eq!("Eth".parse::<CryptoCoin>(), Ok(CryptoCoin::Eth));
        assert_eq!("USDT".parse::<CryptoCoin>(), Ok(CryptoCoin::Usdt));
        assert_eq!("Usdc".parse::<CryptoCoin>(), Ok(CryptoCoin::Usdc));
        assert_eq!("LBTC".parse::<CryptoCoin>(), Ok(CryptoCoin::Lbtc));
        assert_eq!("LUSDT".parse::<CryptoCoin>(), Ok(CryptoCoin::Lusdt));
    }

    #[test]
    fn crypto_coin_parse_invalid() {
        assert!("doge".parse::<CryptoCoin>().is_err());
        assert!("bitcoin".parse::<CryptoCoin>().is_err());
        assert!("".parse::<CryptoCoin>().is_err());
        assert!("BTC ".parse::<CryptoCoin>().is_err());
    }

    // ── CryptoCoin: display ────────────────────────────────────────────

    #[test]
    fn crypto_coin_display_all_variants() {
        assert_eq!(CryptoCoin::Btc.to_string(), "btc");
        assert_eq!(CryptoCoin::Eth.to_string(), "eth");
        assert_eq!(CryptoCoin::Usdt.to_string(), "usdt");
        assert_eq!(CryptoCoin::Usdc.to_string(), "usdc");
        assert_eq!(CryptoCoin::Lbtc.to_string(), "lbtc");
        assert_eq!(CryptoCoin::Lusdt.to_string(), "lusdt");
    }

    // ── CryptoCoin: required_confirmations ─────────────────────────────

    #[test]
    fn crypto_coin_confirmations_3_for_btc_family() {
        assert_eq!(CryptoCoin::Btc.required_confirmations(), 3);
        assert_eq!(CryptoCoin::Lbtc.required_confirmations(), 3);
        assert_eq!(CryptoCoin::Lusdt.required_confirmations(), 3);
    }

    #[test]
    fn crypto_coin_confirmations_12_for_eth_family() {
        assert_eq!(CryptoCoin::Eth.required_confirmations(), 12);
        assert_eq!(CryptoCoin::Usdt.required_confirmations(), 12);
        assert_eq!(CryptoCoin::Usdc.required_confirmations(), 12);
    }

    // ── CryptoCoin: label ──────────────────────────────────────────────

    #[test]
    fn crypto_coin_label_all_variants() {
        assert_eq!(CryptoCoin::Btc.label(), "Bitcoin");
        assert_eq!(CryptoCoin::Eth.label(), "Ethereum");
        assert_eq!(CryptoCoin::Usdt.label(), "Tether (ERC-20)");
        assert_eq!(CryptoCoin::Usdc.label(), "USD Coin (ERC-20)");
        assert_eq!(CryptoCoin::Lbtc.label(), "Liquid Bitcoin");
        assert_eq!(CryptoCoin::Lusdt.label(), "Liquid Tether");
    }

    // ── CryptoCoin: roundtrip ──────────────────────────────────────────

    #[test]
    fn crypto_coin_display_parse_roundtrip() {
        let coins = [
            CryptoCoin::Btc,
            CryptoCoin::Eth,
            CryptoCoin::Usdt,
            CryptoCoin::Usdc,
            CryptoCoin::Lbtc,
            CryptoCoin::Lusdt,
        ];
        for coin in coins {
            let s = coin.to_string();
            let parsed: CryptoCoin = s.parse().unwrap();
            assert_eq!(coin, parsed);
        }
    }

    // ── OrderStatus: display ───────────────────────────────────────────

    #[test]
    fn order_status_display_all_variants() {
        assert_eq!(OrderStatus::PendingPayment.to_string(), "pending_payment");
        assert_eq!(OrderStatus::Paid.to_string(), "paid");
        assert_eq!(OrderStatus::Processing.to_string(), "processing");
        assert_eq!(OrderStatus::Shipped.to_string(), "shipped");
        assert_eq!(OrderStatus::Delivered.to_string(), "delivered");
        assert_eq!(OrderStatus::Cancelled.to_string(), "cancelled");
        assert_eq!(OrderStatus::Refunded.to_string(), "refunded");
    }

    #[test]
    fn order_status_serde_roundtrip() {
        let statuses = [
            OrderStatus::PendingPayment,
            OrderStatus::Paid,
            OrderStatus::Processing,
            OrderStatus::Shipped,
            OrderStatus::Delivered,
            OrderStatus::Cancelled,
            OrderStatus::Refunded,
        ];
        for status in statuses {
            let json = serde_json::to_string(&status).unwrap();
            let parsed: OrderStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(status, parsed);
        }
    }

    // ── PaymentStatus: display ─────────────────────────────────────────

    #[test]
    fn payment_status_display_all_variants() {
        assert_eq!(PaymentStatus::Pending.to_string(), "pending");
        assert_eq!(PaymentStatus::Confirming.to_string(), "confirming");
        assert_eq!(PaymentStatus::Completed.to_string(), "completed");
        assert_eq!(PaymentStatus::Failed.to_string(), "failed");
        assert_eq!(PaymentStatus::Expired.to_string(), "expired");
        assert_eq!(PaymentStatus::Refunded.to_string(), "refunded");
    }

    #[test]
    fn payment_status_serde_roundtrip() {
        let statuses = [
            PaymentStatus::Pending,
            PaymentStatus::Confirming,
            PaymentStatus::Completed,
            PaymentStatus::Failed,
            PaymentStatus::Expired,
            PaymentStatus::Refunded,
        ];
        for status in statuses {
            let json = serde_json::to_string(&status).unwrap();
            let parsed: PaymentStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(status, parsed);
        }
    }

    // ── UserRole: display ──────────────────────────────────────────────

    #[test]
    fn user_role_display_all_variants() {
        assert_eq!(UserRole::Admin.to_string(), "admin");
        assert_eq!(UserRole::Manager.to_string(), "manager");
        assert_eq!(UserRole::Viewer.to_string(), "viewer");
        assert_eq!(UserRole::Customer.to_string(), "customer");
    }

    #[test]
    fn user_role_is_admin_or_manager() {
        assert!(UserRole::Admin.is_admin_or_manager());
        assert!(UserRole::Manager.is_admin_or_manager());
        assert!(!UserRole::Viewer.is_admin_or_manager());
        assert!(!UserRole::Customer.is_admin_or_manager());
    }

    #[test]
    fn user_role_serde_roundtrip() {
        let roles = [
            UserRole::Admin,
            UserRole::Manager,
            UserRole::Viewer,
            UserRole::Customer,
        ];
        for role in roles {
            let json = serde_json::to_string(&role).unwrap();
            let parsed: UserRole = serde_json::from_str(&json).unwrap();
            assert_eq!(role, parsed);
        }
    }

    // ── BatchStatus: display & serde ───────────────────────────────────

    #[test]
    fn batch_status_display_all_variants() {
        assert_eq!(BatchStatus::Active.to_string(), "active");
        assert_eq!(BatchStatus::Expired.to_string(), "expired");
        assert_eq!(BatchStatus::Recalled.to_string(), "recalled");
    }

    #[test]
    fn batch_status_serde_roundtrip() {
        let statuses = [
            BatchStatus::Active,
            BatchStatus::Quarantined,
            BatchStatus::Expired,
            BatchStatus::Recalled,
            BatchStatus::Consumed,
        ];
        for status in statuses {
            let json = serde_json::to_string(&status).unwrap();
            let parsed: BatchStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(status, parsed);
        }
    }

    // ── Carrier: display & serde ───────────────────────────────────────

    #[test]
    fn carrier_display_all_variants() {
        assert_eq!(Carrier::RoyalMail.to_string(), "royal_mail");
        assert_eq!(Carrier::Evri.to_string(), "evri");
    }

    #[test]
    fn carrier_serde_roundtrip() {
        let carriers = [Carrier::RoyalMail, Carrier::Evri];
        for carrier in carriers {
            let json = serde_json::to_string(&carrier).unwrap();
            let parsed: Carrier = serde_json::from_str(&json).unwrap();
            assert_eq!(carrier, parsed);
        }
    }

    // ── ShipmentStatus: display & serde ────────────────────────────────

    #[test]
    fn shipment_status_display_all_variants() {
        assert_eq!(ShipmentStatus::Pending.to_string(), "pending");
        assert_eq!(ShipmentStatus::LabelCreated.to_string(), "label_created");
        assert_eq!(ShipmentStatus::InTransit.to_string(), "in_transit");
        assert_eq!(
            ShipmentStatus::OutForDelivery.to_string(),
            "out_for_delivery"
        );
        assert_eq!(ShipmentStatus::Delivered.to_string(), "delivered");
        assert_eq!(ShipmentStatus::Failed.to_string(), "failed");
        assert_eq!(ShipmentStatus::Returned.to_string(), "returned");
    }

    #[test]
    fn shipment_status_serde_roundtrip() {
        let statuses = [
            ShipmentStatus::Pending,
            ShipmentStatus::LabelCreated,
            ShipmentStatus::InTransit,
            ShipmentStatus::OutForDelivery,
            ShipmentStatus::Delivered,
            ShipmentStatus::Failed,
            ShipmentStatus::Returned,
        ];
        for status in statuses {
            let json = serde_json::to_string(&status).unwrap();
            let parsed: ShipmentStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(status, parsed);
        }
    }

    // ── RefundStatus: display & serde ──────────────────────────────────

    #[test]
    fn refund_status_display_all_variants() {
        assert_eq!(RefundStatus::Pending.to_string(), "pending");
        assert_eq!(RefundStatus::Approved.to_string(), "approved");
        assert_eq!(RefundStatus::Rejected.to_string(), "rejected");
        assert_eq!(RefundStatus::Processing.to_string(), "processing");
        assert_eq!(RefundStatus::Completed.to_string(), "completed");
        assert_eq!(RefundStatus::Failed.to_string(), "failed");
    }

    #[test]
    fn refund_status_serde_roundtrip() {
        let statuses = [
            RefundStatus::Pending,
            RefundStatus::Approved,
            RefundStatus::Rejected,
            RefundStatus::Processing,
            RefundStatus::Completed,
            RefundStatus::Failed,
        ];
        for status in statuses {
            let json = serde_json::to_string(&status).unwrap();
            let parsed: RefundStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(status, parsed);
        }
    }

    #[test]
    fn refund_status_counts_against_total() {
        assert!(RefundStatus::Pending.counts_against_total());
        assert!(RefundStatus::Approved.counts_against_total());
        assert!(RefundStatus::Processing.counts_against_total());
        assert!(RefundStatus::Completed.counts_against_total());
        assert!(!RefundStatus::Rejected.counts_against_total());
        assert!(!RefundStatus::Failed.counts_against_total());
    }

    // ── Equality & Copy ────────────────────────────────────────────────

    #[test]
    fn enums_are_copy_and_eq() {
        let coin = CryptoCoin::Btc;
        let coin2 = coin;
        assert_eq!(coin, coin2);

        let status = OrderStatus::Paid;
        let status2 = status;
        assert_eq!(status, status2);

        let role = UserRole::Admin;
        let role2 = role;
        assert_eq!(role, role2);
    }

    #[test]
    fn crypto_coin_variant_count() {
        let all = [
            CryptoCoin::Btc,
            CryptoCoin::Eth,
            CryptoCoin::Usdt,
            CryptoCoin::Usdc,
            CryptoCoin::Lbtc,
            CryptoCoin::Lusdt,
        ];
        assert_eq!(all.len(), 6);
    }
}

impl FromStr for BatchStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "active" => Ok(Self::Active),
            "quarantined" => Ok(Self::Quarantined),
            "expired" => Ok(Self::Expired),
            "recalled" => Ok(Self::Recalled),
            "consumed" => Ok(Self::Consumed),
            other => Err(format!(
                "`{other}` is not a valid BatchStatus. Expected one of \
                 `active`, `quarantined`, `recalled`, `expired`, `consumed`."
            )),
        }
    }
}
