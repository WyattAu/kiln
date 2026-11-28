//! Input parameter object for order creation.
//!
//! Replaces the 15-argument `create_order_with_items` signature with
//! a single structured input, improving readability and maintainability.
//!
//! All promo-code and affiliate-referral side effects (validated discount,
//! `promo_code_usages` row, `affiliate_referrals` row) are recorded in the
//! **same transaction** as the order insert — atomic by construction.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use uuid::Uuid;

/// Outcome of a successful promo validation pass.
///
/// Captured in [`CreateOrderInput`] so the repository layer can persist
/// the snapshot (`promo_code_id`, `discount_amount`, `free_shipping`) without
/// re-running validation logic.
#[derive(Debug, Clone, Default)]
pub struct AppliedPromo {
    /// FK into `promo_codes.id`.
    pub promo_code_id: Uuid,
    /// The promo code text (e.g. `"SAVE10"`) — denormalised onto the order
    /// so invoices can show the code without a `promo_codes` join.
    pub code: String,
    /// Discount to subtract from (subtotal + shipping).
    pub discount_amount: Decimal,
    /// Whether the promo grants free shipping.
    pub free_shipping: bool,
}

/// Durable order-attribution snapshot captured at checkout.
///
/// Written into `order_attribution` in the same transaction as the order
/// so revenue can always be attributed to an acquisition channel without
/// depending on volatile session data.
#[derive(Debug, Clone, Default)]
pub struct OrderAttribution<'a> {
    pub visitor_id: Option<&'a str>,
    pub client_session_id: Option<&'a str>,
    pub channel: Option<&'a str>,
    pub utm_source: Option<&'a str>,
    pub utm_medium: Option<&'a str>,
    pub utm_campaign: Option<&'a str>,
    pub utm_content: Option<&'a str>,
    pub utm_term: Option<&'a str>,
    pub referrer: Option<&'a str>,
    pub landing_path: Option<&'a str>,
}

/// One order line as persisted: variant id, denormalized names, price,
/// quantity, and optional customer notes.
pub type ItemLine<'a> = (
    Uuid,
    &'a str,
    &'a str,
    Decimal,
    i32,
    Option<&'a str>,
    serde_json::Value,
);
/// All data needed to create an order with items, optional promo, and
/// optional affiliate referral in a single transaction.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct CreateOrderInput<'a> {
    // ── Customer & order header ─────────────────────────────────────
    /// Human-readable order number (e.g., "KP-20260706-1234").
    pub order_number: &'a str,
    /// Customer email address.
    pub email: &'a str,
    /// Customer first name.
    pub first_name: &'a str,
    /// Customer last name.
    pub last_name: &'a str,
    /// Customer phone number (optional).
    pub phone: Option<&'a str>,
    /// Order notes (optional).
    pub notes: Option<&'a str>,
    pub gift_wrap: bool,
    pub gift_message: Option<&'a str>,

    // ── Money ───────────────────────────────────────────────────────
    /// Sum of item prices before shipping and before promo discount.
    pub subtotal: Decimal,
    /// Shipping cost (already zero if `applied_promo.free_shipping`).
    pub shipping_cost: Decimal,
    /// Total order value (subtotal + shipping − discount).
    pub total: Decimal,
    /// Customer opted into the shipping-insurance guarantee at checkout.
    pub shipping_insurance: bool,
    /// Consent evidence captured server-side (GDPR/PECR): 18+ age attestation.
    pub consent_age: bool,
    /// Consent evidence: research-use-only acknowledgement.
    pub consent_research: bool,
    /// Consent evidence: terms & conditions acceptance.
    pub consent_terms: bool,
    /// OPTIONAL marketing/ads consent (opt-in). Gates CAPI uploads.
    pub consent_ads: bool,
    /// Insurance fee to snapshot (brand-config `insurance_cost`); zero when
    /// insurance is not selected. Server-derived, never client-supplied.
    pub insurance_fee: Decimal,

    // ── Security & addresses ────────────────────────────────────────
    /// Secure token for order access (used in URLs).
    pub secure_token: Uuid,
    /// Shipping address as JSON.
    pub shipping_address: Option<&'a serde_json::Value>,
    /// Billing address as JSON.
    pub billing_address: Option<&'a serde_json::Value>,

    // ── Identity & payment ──────────────────────────────────────────
    /// Authenticated user ID (if logged in).
    pub user_id: Option<Uuid>,
    /// When true, apply the customer's refund-quota credit inside the
    /// creation transaction (atomic balance deduction + total reduction).
    pub apply_credit: bool,
    /// Payment method selected at checkout.
    pub payment_method: &'a str,
    /// Owning vendor (marketplace). Derived at creation from the items —
    /// `None` for operator-direct baskets, `Some` for a single-vendor basket.
    /// Mixed-vendor baskets are rejected by the route, not the repo.
    pub vendor_id: Option<Uuid>,
    /// Fulfilment method owning this order's lifecycle (`shipment` for
    /// every legacy order; `collection` for takeaway/collection; `locker`
    /// for courier-to-locker).
    pub fulfilment_method: &'a str,
    /// Destination locker site for `fulfilment_method = "locker"`.
    pub locker_site_id: Option<Uuid>,
    /// Locale for transactional email rendering (e.g. `"en"`, `"de"`).
    /// Set by the frontend from the URL locale segment. Workers read this
    /// column to pick the right translation catalog.
    pub locale: &'a str,

    // ── FX lock (v7 multi-currency) ─────────────────────────────
    /// Customer's chosen display currency (one of `FX_DISPLAY_CURRENCIES`).
    pub display_currency: &'a str,
    /// Display total in `display_currency` (GBP total × locked rate).
    pub display_total: Decimal,
    /// Locked GBP→display rate at `OrderCreate`.
    pub fx_rate_locked: Decimal,
    /// When the rate was locked.
    pub fx_rate_locked_at: DateTime<Utc>,
    /// Rate-source identifier (e.g. `ecb_14:15+boe_16:00`).
    pub fx_rate_source: &'a str,
    /// When the 30-minute lock expires.
    pub fx_rate_lock_expires_at: DateTime<Utc>,

    // ── Line items ──────────────────────────────────────────────────
    /// Order line items: `(variant_id, product_name, variant_name, price, quantity)`.
    pub items: &'a [ItemLine<'a>],

    // ── Scheduling (Wave E2) ────────────────────────────────────────
    /// Customer-chosen fire-at time (`None` = ASAP). The kitchen should
    /// start prep at `scheduled_for − vendor prep_minutes`.
    pub scheduled_for: Option<DateTime<Utc>>,

    // ── Dispatch checkout (Wave M2) ────────────────────────────────
    /// Delivery address snapshot for dispatch/vendor-delivery orders
    /// (same freeze-at-order-time discipline as `shipping_address`).
    pub delivery_address: Option<&'a serde_json::Value>,

    // ── Tipping (Wave E3) ───────────────────────────────────────────
    /// Customer tip for the courier. Server-clamped; already included
    /// in `total`. Never commissionable.
    pub tip_amount: Decimal,

    // ── Promo (optional) ────────────────────────────────────────────
    /// Validated promo to apply. When set, a `promo_code_usages` row is
    /// inserted in the same transaction as the order.
    pub applied_promo: Option<AppliedPromo>,

    // ── Sitewide automatic discount ─────────────────────────────
    /// Codeless sitewide discount (e.g. Black Friday) already resolved by
    /// the caller under winner-takes-all rules. Added to `discount_amount`
    /// with `promo_code`/`promo_code_id` NULL: no `promo_code_usages` row,
    /// attribution by date window rather than by code.
    pub auto_discount: Decimal,

    // ── Affiliate referral (optional) ───────────────────────────────
    /// Referral code captured at checkout (typically `?ref=CODE` cookie).
    /// When the code matches an active affiliate, a `affiliate_referrals`
    /// row is inserted in the same transaction as the order.
    pub referral_code: Option<&'a str>,

    // ── Analytics attribution (optional) ────────────────────────────
    /// First-party attribution snapshot (visitor, session, UTM, referrer).
    /// Written into `order_attribution` in the same transaction.
    pub attribution: Option<OrderAttribution<'a>>,
}

impl CreateOrderInput<'_> {}
