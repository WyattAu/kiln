//! Post-transaction hook contracts for brand extensions.
//!
//! The engine owns CORE commerce effects (invoice, emails, fulfilment,
//! stock, loyalty/referral/creator commission). Brand-specific policy —
//! e.g. Kingston's 10% crypto cashback, guest-order linking at
//! registration — registers hooks here instead of living inside engine
//! internals. Both confirmation paths (`payment_pipeline` for bank rails +
//! admin confirmations, `payment_poller` for on-chain crypto) invoke the
//! SAME registry, which is what prevents the parity-bug class.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use uuid::Uuid;

/// Everything a brand hook needs about a confirmed payment.
#[derive(Debug, Clone)]
pub struct PaymentConfirmation {
    /// Confirmed order.
    pub order_id: Uuid,
    /// Human order number (e.g. `KP-20260904-0274`).
    pub order_number: String,
    /// `None` for guest orders.
    pub user_id: Option<Uuid>,
    /// Order contact email.
    pub email: String,
    /// Customer given name (may be empty).
    pub first_name: String,
    /// Promo code attached to the order, if any.
    pub promo_code: Option<String>,
    /// Order total in GBP base currency.
    pub total: Decimal,
    /// Pre-discount subtotal.
    pub subtotal: Decimal,
    /// Discount applied (promo/credit).
    pub discount_amount: Decimal,
    /// e.g. `crypto`, `fena`, `revolut`, `niftipay`.
    pub payment_method: String,
    /// Human rail label used in notifications (`Crypto`, `Fena`, …).
    pub provider: String,
    /// Locale for brand-side localised effects.
    pub locale: String,
    /// Secure order token (guest order-page access).
    pub secure_token: Uuid,
    /// When the confirmation ran.
    pub confirmed_at: DateTime<Utc>,
}

/// Fired exactly once per payment confirmation, from BOTH the pipeline
/// and the on-chain poller.
///
/// Hooks must be idempotent (at-least-once delivery) and warn-only — a
/// failing hook must never fail the payment.
#[async_trait::async_trait]
pub trait PaymentConfirmedHook: Send + Sync {
    /// Called once per confirmed payment. Implementations must be
    /// idempotent and never propagate failures.
    async fn on_payment_confirmed(&self, ctx: &PaymentConfirmation);
}

/// Fired once after a user account is created (registration).
#[derive(Debug, Clone)]
pub struct UserRegistered {
    /// New account id.
    pub user_id: Uuid,
    /// Normalized registration email.
    pub email: String,
    /// Given name (may be empty).
    pub first_name: String,
    /// Family name (may be empty).
    pub last_name: String,
}

/// Fired once after a user account is created (registration).
#[async_trait::async_trait]
pub trait UserRegisteredHook: Send + Sync {
    /// Called once per registration. Implementations must be idempotent
    /// and never propagate failures.
    async fn on_user_registered(&self, user: &UserRegistered);
}
