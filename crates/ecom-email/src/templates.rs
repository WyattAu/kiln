//! Email templates using Tera.
//!
//! All templates extend `base`, which provides the shared header, footer,
//! design tokens, preheader block, and MSO conditionals. Per-template data
//! is passed as any `Serialize` value; brand-wide values are passed via
//! [`EmailGlobals`] and accessed in templates as `{{ global.<field> }}`.

use anyhow::{Context, Result};
use ecom_core::brand_config::{BrandConfig, NavLink, PaymentConfig};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};
use tera::Tera;

use crate::i18n;

/// ISO 4217 currency code emitted on every transactional amount whose
/// template does not yet derive currency from a per-customer context.
///
/// The brand currently sells in GBP only (no multi-currency selection in
/// checkout today). When multi-currency lands, callers should pass the
/// `currency` field from the order/payment instead of relying on this
/// constant. Defined here so `OrderConfirmationData` always renders a
/// non-empty currency code and the tfoot totals remain well-formed.
pub const DEFAULT_ORDER_EMAIL_CURRENCY: &str = "GBP";

/// Format a [`Decimal`] as a fixed 2-decimal-place money string.
///
/// Trailing scale left behind by arithmetic (e.g. promo-percentage
/// division) must never leak into the rendered email — `195.3000` would
/// alarm customers.
#[must_use]
pub fn format_amount(d: Decimal) -> String {
    // `round_dp(2)` keeps scale 0 on zero, which would print as "0" —
    // money must always show two decimals.
    if d.is_zero() {
        return "0.00".to_string();
    }
    format!("{}", d.round_dp(2))
}

/// A navigation link for the email header nav bar.
///
/// Mirrors [`ecom_core::brand_config::NavLink`]: `href` is the raw relative
/// path (e.g. `/products`) and `url` is the absolute URL resolved against the
/// current locale's storefront base, so the template renders `url` directly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailNavLink {
    /// Display label (e.g. "Products").
    pub label: String,
    /// Relative path from the storefront root (e.g. `/products`); kept so
    /// [`EmailGlobals::with_locale`] can re-resolve `url` per locale.
    #[serde(default)]
    pub href: String,
    /// Absolute URL for the current locale (e.g.
    /// `<https://brand.example/sv/products>`).
    pub url: String,
}

/// Relative legal-page paths, kept so [`EmailGlobals::with_locale`] can
/// re-resolve the absolute legal URLs per customer locale.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RawLegalPaths {
    terms: String,
    privacy: String,
    refund: String,
    cookies: String,
}

/// Join a brand base URL with a relative path, handling trailing slashes.
///
/// `base` may or may not end with `/`; `path` may or may not start with `/`.
/// Absolute URLs (starting with `http://` or `https://`) are returned as-is.
#[must_use]
fn format_absolute_url(base: &str, path: &str) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_string();
    }
    let base = base.trim_end_matches('/');
    let path = path.strip_prefix('/').unwrap_or(path);
    format!("{base}/{path}")
}

/// Template name constants.
pub mod template_names {
    /// Order confirmation email.
    pub const ORDER_CONFIRMATION: &str = "order_confirmation";
    /// Payment received notification.
    pub const PAYMENT_RECEIVED: &str = "payment_received";
    /// Payment failed notification.
    pub const PAYMENT_FAILED: &str = "payment_failed";
    /// Referral invite sent after a confirmed payment.
    pub const REFERRAL: &str = "referral";
    /// Order shipped notification.
    pub const ORDER_SHIPPED: &str = "order_shipped";
    /// Order delivered notification.
    pub const ORDER_DELIVERED: &str = "order_delivered";
    /// Contact form notification (to admin).
    pub const CONTACT_NOTIFICATION: &str = "contact_notification";
    /// Subscription cycle invoice (billing due).
    pub const SUBSCRIPTION_INVOICE: &str = "subscription_invoice";
    /// Subscription paused confirmation.
    pub const SUBSCRIPTION_PAUSED: &str = "subscription_paused";
    /// Subscription cancelled confirmation.
    pub const SUBSCRIPTION_CANCELLED: &str = "subscription_cancelled";
    /// Abandoned cart reminder.
    pub const ABANDONED_CART: &str = "abandoned_cart";
    /// Reorder reminder digest for consumable products (one per customer).
    pub const REORDER_REMINDER_DIGEST: &str = "reorder_reminder_digest";
    /// Post-delivery review request (14 days after delivery, one per order).
    pub const REVIEW_NUDGE: &str = "review_nudge";
    /// Branded invoice (with PDF attachment) sent on order/payment completion.
    pub const INVOICE: &str = "invoice";
    /// Refund approved notification (to customer).
    pub const REFUND_APPROVED: &str = "refund_approved";
    /// Refund processed / completed notification (to customer).
    pub const REFUND_PROCESSED: &str = "refund_processed";
    /// Refund rejected notification (to customer).
    pub const REFUND_REJECTED: &str = "refund_rejected";
    /// Refund requested notification (to admin).
    pub const REFUND_REQUESTED: &str = "refund_requested";
}

/// Brand-wide values injected into every email template as `{{ global.* }}`.
///
/// Built once at startup from [`BrandConfig`] and the public base URL.
/// Templates can assume these values are always present (though some
/// strings may be empty, in which case templates should conditional-render).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailGlobals {
    /// Brand display name (e.g. "Kingston Peptides").
    pub brand_name: String,
    /// Legal entity name (e.g. "Kingston Peptides").
    pub legal_name: String,
    /// Hex accent colour used for buttons and links.
    pub accent_color: String,
    /// Absolute URL of the email-header logo. Empty = render text wordmark.
    pub logo_url: String,
    /// Short footer line (e.g. "Kingston Peptides — For research use only.").
    pub footer_text: String,
    /// Companies House registration number (empty if not registered).
    pub company_number: String,
    /// Multi-line registered office address.
    pub registered_office: String,
    /// Public base URL for absolute links (e.g. `<https://brand.example>`).
    /// Never carries a locale segment: used for non-storefront links such as
    /// the unsubscribe API route and the admin refund-review page, which live
    /// at the unlocalized root.
    pub base_url: String,
    /// Locale-aware storefront base (e.g. `<https://kingstonpeptides.com/sv>`),
    /// equal to [`Self::base_url`] when locale-prefixing is disabled.
    /// `nav_links` and the legal URLs are resolved against this base; templates
    /// should use it for every customer-clickable link.
    pub storefront_base_url: String,
    /// Post-order independent-verification links from brand config
    /// ([`EmailBranding::email_verifier_links`]). Empty = the order
    /// confirmation's verification note doesn't render.
    #[serde(default)]
    pub verifier_links: Vec<EmailNavLink>,
    /// Human-readable payment-methods hint, e.g.
    /// "Pay using Bank Transfer, Cryptocurrency, or Direct Debit."
    pub payment_hint: String,
    /// Locale used to translate the email body via the `t()` Tera function
    /// (e.g. `"en"`, `"de"`, `"fr"`). Falls back to English at lookup time
    /// for any missing key. Set per-email via [`EmailGlobals::with_locale`].
    pub locale: String,

    /// Customer support email (e.g. "info@brand.example").
    /// Empty = don't render the support-contact line.
    pub contact_email: String,
    /// Absolute Terms of Service URL (e.g. `<https://kingstonpeptides.com/terms>`).
    pub terms_url: String,
    /// Absolute Privacy Policy URL.
    pub privacy_url: String,
    /// Absolute Returns / Refund Policy URL.
    pub refund_url: String,
    /// Absolute Cookie Policy URL.
    pub cookies_url: String,
    /// Header navigation links (Homepage, Products, About, Blog, …)
    /// rendered as a horizontal nav bar under the logo.
    pub nav_links: Vec<EmailNavLink>,

    /// Allowlist of locales vetted for customer-facing email rendering.
    /// Populated from `brand.localization.email_enabled_locales` at startup.
    /// `with_locale` passes through locales inside this set verbatim;
    /// locales outside the set are demoted to the existing `locale` value
    /// (the brand default set by [`EmailGlobals::from_brand`]) and a
    /// `tracing::warn!` is emitted. This is the production gate that
    /// prevents LLM-drafted translations from reaching customers before
    /// native-speaker review per §14 of `docs/TRANSLATION_REVIEW.md`.
    #[serde(skip, default)]
    pub email_locale_allowlist: Arc<Vec<String>>,

    /// Whether storefront URLs carry a locale segment
    /// (`brand.localization.locale_prefixed_urls`).
    #[serde(skip, default)]
    locale_prefixed_urls: bool,

    /// Relative legal-page paths (e.g. `/terms`) resolved against
    /// `storefront_base_url` in `from_brand`/`with_locale`.
    #[serde(skip, default)]
    raw_legal_paths: RawLegalPaths,
}

impl EmailGlobals {
    /// Build globals from a parsed `BrandConfig`, the public base URL, and
    /// the default locale (typically `brand.localization.default_locale`).
    #[must_use]
    pub fn from_brand(brand: &BrandConfig, base_url: String, locale: String) -> Self {
        let email = &brand.email;
        let legal = &brand.legal;
        let contact = &brand.contact;
        let addr = &contact.address;
        // Build the registered-office line, skipping empty components. This
        // is pre-formatted as a single comma-separated line so the template
        // doesn't need a Tera replace filter.
        let registered_office = [
            addr.line1.as_str(),
            addr.line2.as_str(),
            addr.city.as_str(),
            addr.region.as_str(),
            addr.postal_code.as_str(),
            addr.country.as_str(),
        ]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(", ");

        let legal_name = if brand.brand.legal_name.is_empty() {
            brand.brand.name.clone()
        } else {
            brand.brand.legal_name.clone()
        };

        // Storefront links carry the locale segment (default locale at boot);
        // `base_url` stays raw for non-storefront links (unsubscribe, admin).
        let locale_prefixed_urls = brand.localization.locale_prefixed_urls;
        let storefront_base_url = if locale_prefixed_urls && !locale.is_empty() {
            format_absolute_url(&base_url, &locale)
        } else {
            base_url.clone()
        };

        // Resolve header nav links to absolute URLs for the email nav bar.
        let nav_links: Vec<EmailNavLink> = brand
            .navigation
            .header
            .iter()
            .map(|NavLink { label, href }| EmailNavLink {
                label: label.clone(),
                href: href.clone(),
                url: format_absolute_url(&storefront_base_url, href),
            })
            .collect();

        Self {
            brand_name: brand.brand.name.clone(),
            legal_name,
            accent_color: email.accent_color.clone(),
            logo_url: email.logo_url.clone(),
            footer_text: email.footer_text.clone(),
            company_number: legal.company_number.clone(),
            registered_office,
            contact_email: contact.email.clone(),
            terms_url: format_absolute_url(&storefront_base_url, &legal.terms_url),
            privacy_url: format_absolute_url(&storefront_base_url, &legal.privacy_url),
            refund_url: format_absolute_url(&storefront_base_url, &legal.refund_url),
            cookies_url: format_absolute_url(&storefront_base_url, &legal.cookies_url),
            nav_links,
            verifier_links: brand
                .email
                .email_verifier_links
                .iter()
                .map(|NavLink { label, href }| EmailNavLink {
                    label: label.clone(),
                    // Verifier links are external absolute URLs — no
                    // storefront-base resolution needed.
                    href: href.clone(),
                    url: href.clone(),
                })
                .collect(),
            base_url,
            storefront_base_url,
            payment_hint: payment_methods_hint(&brand.payments),
            locale,
            email_locale_allowlist: Arc::new(brand.localization.email_enabled_locales.clone()),
            locale_prefixed_urls,
            raw_legal_paths: RawLegalPaths {
                terms: legal.terms_url.clone(),
                privacy: legal.privacy_url.clone(),
                refund: legal.refund_url.clone(),
                cookies: legal.cookies_url.clone(),
            },
        }
    }

    /// Return a new [`EmailGlobals`] with the given locale, preserving all
    /// other brand values. Used to render the same email in a customer's
    /// locale (per `orders.locale`) without rebuilding the whole struct.
    ///
    /// When locale-prefixed storefront URLs are enabled, `storefront_base_url`,
    /// `nav_links`, and the legal URLs are re-resolved onto the customer's
    /// locale segment; `base_url` stays raw (unsubscribe API, admin links).
    ///
    /// Production gate: if `locale` is not in `email_locale_allowlist`, this
    /// falls back to the existing `locale` and emits a `tracing::warn!` — LLM-
    /// drafted translations (catalog-only) must not reach customer email. Callers
    /// must pass the *output* `globals.locale` to [`crate::i18n::subject`] so the
    /// subject line tracks the body locale after this clamp.
    #[must_use]
    pub fn with_locale(&self, locale: String) -> Self {
        if !self.email_locale_allowlist.iter().any(|l| l == &locale) {
            tracing::warn!(
                requested = %locale,
                allowed = ?self.email_locale_allowlist,
                "Requested locale is not in email_locale_allowlist; \
                 falling back to brand default for this email render"
            );
            return self.clone();
        }
        if !self.locale_prefixed_urls {
            return Self {
                locale,
                ..self.clone()
            };
        }
        let storefront_base_url = format_absolute_url(&self.base_url, &locale);
        Self {
            locale,
            storefront_base_url: storefront_base_url.clone(),
            nav_links: self
                .nav_links
                .iter()
                .map(|link| EmailNavLink {
                    label: link.label.clone(),
                    href: link.href.clone(),
                    url: format_absolute_url(&storefront_base_url, &link.href),
                })
                .collect(),
            terms_url: format_absolute_url(&storefront_base_url, &self.raw_legal_paths.terms),
            privacy_url: format_absolute_url(&storefront_base_url, &self.raw_legal_paths.privacy),
            refund_url: format_absolute_url(&storefront_base_url, &self.raw_legal_paths.refund),
            cookies_url: format_absolute_url(&storefront_base_url, &self.raw_legal_paths.cookies),
            ..self.clone()
        }
    }
}

/// Build a short, customer-facing sentence describing the enabled, non-subscription-only
/// payment methods. Used in body copy of `abandoned_cart`, `reorder_reminder`, and
/// `subscription_invoice` templates.
fn payment_methods_hint(payments: &PaymentConfig) -> String {
    // Iterate in stable, customer-friendly order. Subscription-only providers
    // (e.g. gocardless for Direct Debit) are excluded from the marketing hint
    // because a first-time customer can't use them at checkout.
    const ORDER: &[(&str, &str)] = &[
        ("wallid", "Bank Transfer"),
        ("crypto", "Cryptocurrency"),
        ("gocardless_ibp", "Instant Bank Pay"),
        ("stripe", "Credit or Debit Card"),
        ("paypal", "PayPal"),
        ("fena", "Bank Transfer"),
    ];
    let labels: Vec<&str> = ORDER
        .iter()
        .filter(|(key, _)| {
            payments
                .providers
                .get(*key)
                .is_some_and(|p| p.enabled && !p.subscription_only)
        })
        .map(|(_, label)| *label)
        // Dedupe (wallid and fena both say "Bank Transfer")
        .fold(Vec::new(), |mut acc, label| {
            if !acc.contains(&label) {
                acc.push(label);
            }
            acc
        });
    if labels.is_empty() {
        "Pay using a secure payment method from the order page.".to_string()
    } else if labels.len() == 1 {
        format!("Pay using {}.", labels[0])
    } else if labels.len() == 2 {
        // Two items: no comma ("Pay using Bank Transfer or Cryptocurrency.")
        format!("Pay using {} or {}.", labels[0], labels[1])
    } else {
        let last = labels.last().expect("checked len > 2 above");
        let head = &labels[..labels.len() - 1];
        format!("Pay using {}, or {last}.", head.join(", "))
    }
}

/// Data for the order confirmation email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderConfirmationData {
    /// Customer first name.
    pub first_name: String,
    /// Order number (e.g. KP-20240101-0001).
    pub order_number: String,
    /// Order date, pre-formatted for display.
    pub order_date: String,
    /// Order total in GBP.
    pub total: String,
    /// Shipping cost in GBP.
    pub shipping: String,
    /// Insurance fee in GBP (empty when insurance not selected).
    pub insurance_fee: String,
    /// Whether the customer opted into shipping insurance. Drives whether
    /// the "Delivery protection" row renders at all — hidden entirely
    /// when the customer did not select it.
    pub insurance_selected: bool,
    /// Order subtotal in GBP (before any promo discount). Rendered so the
    /// totals add up when a promo discount was applied.
    pub subtotal: String,
    /// Promo discount in GBP (empty string when no promo was applied).
    #[serde(default)]
    pub discount: String,
    /// Number of items in the order.
    pub item_count: usize,
    /// List of item descriptions.
    pub items: Vec<OrderItemData>,
    /// Secure token for order lookup URL.
    pub order_token: String,
    /// Absolute URL of the wire-transfer payment page (`/payment/wire`).
    /// Empty for non-wire orders — the template hides the CTA.
    pub wire_payment_url: String,
    /// Formatted shipping address (multi-line), if available.
    pub shipping_address: Option<String>,
    /// Translation key for the payment method label.
    pub payment_method_key: String,
    /// ISO 4217 currency code (e.g. "GBP"). Rendered alongside every amount
    /// total in the template footer.
    pub currency: String,
    /// Pre-formatted display-currency total hint (e.g. `"2128.77 SEK"`),
    /// rendered as `(≈ …)` next to the GBP total when the customer's chosen
    /// display currency differs from GBP. Empty for GBP orders — the hint
    /// row is hidden by the template.
    #[serde(default)]
    pub display_total_hint: String,
    /// Customer-supplied order notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Gift wrap flag — renders the gift note block when true.
    pub gift_wrap: bool,
    /// Gift message text (only when `gift_wrap`).
    pub gift_message: Option<String>,
}

/// Simplified order item for email display.
///
/// `price`/`line_total` are pre-formatted by the caller per template
/// convention: bare GBP numbers for the order emails (the template appends
/// the currency code), or fully formatted display-currency amounts (via
/// [`crate::money::format_money`]) for the abandoned-cart email, which is
/// rendered exclusively in the customer's currency.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderItemData {
    /// Product name.
    pub product_name: String,
    /// Variant name (e.g. "5mg vial").
    pub variant_name: String,
    /// Price per unit, pre-formatted (see struct docs).
    pub price: String,
    /// Quantity ordered.
    pub quantity: i32,
    /// Line total, pre-formatted (see struct docs).
    pub line_total: String,
    /// Absolute product image URL (empty = the template omits the image).
    #[serde(default)]
    pub image_url: Option<String>,
    /// UK-regulated allergen disclosure for this item (empty = none
    /// recorded). Restated on the confirmation email per FSMS/legal
    /// requirements.
    #[serde(default)]
    pub allergens: Vec<String>,
    /// Customer special instructions for this line (None/empty = none).
    #[serde(default)]
    pub notes: Option<String>,
    /// Paid extras chosen for this line, pre-formatted ("Extra sauce (£1.00)").
    #[serde(default)]
    pub extras: Vec<String>,
}

/// Data for the payment failed email (sent to the customer).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaymentFailedData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Order total that failed to be paid, pre-formatted with currency.
    pub amount: String,
    /// Secure token for the public order lookup URL (retry link).
    pub order_token: String,
}

/// Data for the referral email (sent after a confirmed payment).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferralData {
    /// Customer first name.
    pub first_name: String,
    /// Absolute referral URL carrying the customer's stable code.
    pub referral_url: String,
    /// Referral discount percent (e.g. `"10"`).
    pub discount_percent: String,
    /// One-click marketing unsubscribe URL (empty = omit the link).
    #[serde(default)]
    pub unsubscribe_url: String,
}

/// Data for the payment received email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaymentReceivedData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Order date, pre-formatted for display.
    pub order_date: String,
    /// Payment provider / coin label (e.g. "Bank Transfer", "BTC").
    pub coin: String,
    /// Amount paid (provider-specific).
    pub amount: String,
    /// Order subtotal (before promo) in GBP.
    pub subtotal: String,
    /// Promo code applied, if any (empty string if none).
    pub promo_code: String,
    /// Discount amount from promo in GBP ("0.00" if none).
    pub promo_discount: String,
    /// Subtotal after promo discount (`subtotal` - `promo_discount`) in GBP.
    pub subtotal_after_promo: String,
    /// Shipping cost in GBP.
    pub shipping: String,
    /// Order total in GBP (final amount paid).
    pub gbp_total: String,
    /// ISO 4217 currency code (e.g. "GBP").
    pub currency: String,
    /// Number of confirmations received.
    pub confirmations: i32,
    /// Secure token for the public order lookup URL.
    pub order_token: String,
    /// Line items breakdown.
    pub items: Vec<OrderItemData>,
    /// Formatted shipping address (multi-line), if available.
    pub shipping_address: Option<String>,
    /// Translation key for the payment method label.
    pub payment_method_key: String,
}

/// Data for the order delivered email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderDeliveredData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Secure token for order lookup URL (links to the order page).
    pub order_token: String,
}

/// Data for the order shipped email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderShippedData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Carrier name.
    pub carrier: String,
    /// Tracking number.
    pub tracking_number: String,
    /// Tracking URL.
    pub tracking_url: String,
    /// Secure token for order lookup URL (links to the order page).
    pub order_token: String,
}

/// Data for the contact form notification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactNotificationData {
    /// Sender name.
    pub name: String,
    /// Sender email.
    pub email: String,
    /// Message subject.
    pub subject: String,
    /// Message body.
    pub message: String,
}

/// Data for the subscription cycle invoice email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionInvoiceData {
    /// Customer first name.
    pub first_name: String,
    /// Product name.
    pub product_name: String,
    /// Variant name (e.g. "5mg vial").
    pub variant_name: String,
    /// Cycle number.
    pub cycle_number: i32,
    /// Total amount due in GBP.
    pub total: String,
    /// Due date, pre-formatted for display (e.g. "05 Aug 2026").
    pub due_date: String,
    /// Order number.
    pub order_number: String,
    /// Secure token for order lookup URL.
    pub order_token: String,
}

/// Data for the subscription paused email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionPausedData {
    /// Customer first name.
    pub first_name: String,
    /// Product name.
    pub product_name: String,
    /// Variant name.
    pub variant_name: String,
    /// Quantity per cycle.
    pub quantity: i32,
    /// Price per cycle in GBP, pre-formatted with currency (e.g. `£34.99`).
    pub price: String,
    /// Auto-resume date, if set.
    pub resume_date: Option<String>,
}

/// Data for the subscription cancelled email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionCancelledData {
    /// Customer first name.
    pub first_name: String,
    /// Product name.
    pub product_name: String,
    /// Variant name.
    pub variant_name: String,
    /// Quantity per cycle.
    pub quantity: i32,
    /// Price per cycle in GBP, pre-formatted with currency (e.g. `£34.99`).
    pub price: String,
}

/// Data for the abandoned cart reminder email.
/// Reuses `OrderItemData` for the items table.
///
/// Every amount is pre-formatted **in the customer's display currency only**
/// (via [`crate::money::format_money`]) — GBP never appears. The CTA links to
/// the storefront cart page, so no order token is needed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbandonedCartData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Order total, pre-formatted in the customer's display currency
    /// (e.g. `"1 243,20 kr"`).
    pub total: String,
    /// The store-credit equivalent of the recovery discount, pre-formatted
    /// in the customer's display currency (e.g. `"186,54 kr"`). Computed
    /// with the same `validate_promo` the redeem route applies, so the shown
    /// amount equals the applied amount by construction.
    pub credit_amount: String,
    /// The single-use recovery promo code (e.g. `ABCDEFGH`).
    pub promo_code: String,
    /// Discount percent (e.g. `"15"`), rendered next to the code.
    pub discount_percent: String,
    /// Promo expiry date, pre-formatted (e.g. `"12 Sep 2026"`).
    pub promo_expiry: String,
    /// Order items (structured — quantity/price are mapped correctly;
    /// `price`/`line_total` are pre-formatted in the display currency).
    pub items: Vec<OrderItemData>,
    /// One-click unsubscribe URL (empty = omit the opt-out link).
    pub unsubscribe_url: String,
}

/// A single product in a reorder reminder digest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderDigestItemData {
    /// Product display name.
    pub product_name: String,
    /// Variant display name.
    pub variant_name: String,
    /// Product slug (for the reorder link).
    pub product_slug: String,
    /// Variant image URL (empty = the template renders an initial-letter
    /// placeholder instead).
    pub image_url: Option<String>,
    /// Initial letter of the product name, for the image placeholder.
    pub image_initial: String,
    /// Current price, pre-formatted in the customer's display currency
    /// (e.g. `"1 243,20 kr"`).
    pub price: String,
    /// Localised "time since last order" label (e.g. `"Last ordered 3 weeks ago"`),
    /// pre-rendered by the worker (the i18n engine has no plural rules).
    pub last_ordered_label: String,
}

/// Data for the reorder reminder digest email (one email per customer,
/// listing every product that is due for a reorder, with one loyalty code).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderReminderDigestData {
    /// Customer first name.
    pub first_name: String,
    /// Products due for a reorder (capped at 5 rows by the worker).
    pub items: Vec<ReorderDigestItemData>,
    /// Localised "+N more favourites" line for items beyond the cap,
    /// pre-rendered by the worker (empty = nothing beyond the cap).
    pub more_label: String,
    /// The single-use loyalty promo code (e.g. `ABCDEFGH`).
    pub promo_code: String,
    /// Discount percent (e.g. `"20"`), rendered next to the code.
    pub discount_percent: String,
    /// Promo expiry date, pre-formatted (e.g. `"12 Sep 2026"`).
    pub promo_expiry: String,
    /// One-click unsubscribe URL (empty = omit the opt-out link).
    pub unsubscribe_url: String,
}

/// Data for the post-delivery review request email (one per order,
/// featuring the highest-value line). Research-framed: the ask is for
/// observations on the material, never usage/protocol language.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewNudgeData {
    /// Customer first name.
    pub first_name: String,
    /// Featured product name (highest-value line of the order).
    pub product_name: String,
    /// Featured variant name.
    pub variant_name: String,
    /// Deep link to the product review form (`{storefront}/products/{slug}#reviews`).
    pub review_url: String,
    /// One-click unsubscribe URL (empty = omit the opt-out link).
    pub unsubscribe_url: String,
}

/// A single line item in the invoice email.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvoiceEmailItem {
    /// Human-readable description (product / variant).
    pub description: String,
    /// Quantity supplied.
    pub quantity: i32,
    /// Unit price (net), pre-formatted with currency.
    pub unit_price: String,
    /// Line total (net), pre-formatted with currency.
    pub line_total: String,
}

/// Data for the branded invoice email (sent with a PDF attachment).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvoiceEmailData {
    /// Customer first name.
    pub first_name: String,
    /// Invoice number (e.g. `INV-202607-00042`).
    pub invoice_number: String,
    /// Formatted issue date.
    pub invoice_date: String,
    /// Formatted due date.
    pub due_date: String,
    /// Order number.
    pub order_number: String,
    /// Secure token for order lookup URL.
    pub order_token: String,
    /// Seller trading name.
    pub seller_name: String,
    /// Seller legal entity name.
    pub seller_legal_name: String,
    /// Seller contact email.
    pub seller_email: String,
    /// Seller registered office address.
    pub seller_address: String,
    /// Seller company registration number.
    pub seller_company_number: String,
    /// Buyer full name.
    pub buyer_name: String,
    /// Buyer email.
    pub buyer_email: String,
    /// Buyer address (multi-line).
    pub buyer_address: String,
    /// Line items billed.
    pub items: Vec<InvoiceEmailItem>,
    /// Net subtotal, pre-formatted.
    pub subtotal: String,
    /// Shipping cost, pre-formatted.
    pub shipping: String,
    /// Shipping-insurance fee, pre-formatted (empty when not opted in).
    pub insurance: String,
    /// Tax rate label (e.g. `20%`), or `"0"` when no tax.
    pub tax_rate: String,
    /// Total tax amount, pre-formatted.
    pub tax_amount: String,
    /// Gross total, pre-formatted.
    pub total: String,
    /// Promo discount (pre-formatted with a leading minus sign, empty when none).
    pub discount: String,
    /// The promo code text, if one was applied.
    pub promo_code: Option<String>,
    /// ISO 4217 currency code.
    pub currency: String,
    /// Display name for the tax regime (e.g. `VAT`, `Sales Tax`).
    pub tax_display: String,
    /// Payment method label.
    pub payment_method: String,
    /// Raw payment status key.
    pub payment_status: String,
    /// Human-readable payment-status label.
    pub payment_status_label: String,
    /// Regulatory disclaimer.
    pub disclaimer: String,
    /// Terms-of-service URL.
    pub terms_url: String,
}

/// Data for the refund approved email (sent to the customer).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefundApprovedData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Refund amount, pre-formatted with currency.
    pub amount: String,
    /// Refund disbursement method label.
    pub refund_method: String,
    /// Return shipping instructions (HTML-safe).
    pub return_instructions: String,
    /// Timeline label for receiving funds (e.g. "5-7 working days").
    pub timeline: String,
}

/// Data for the refund processed email (sent to the customer).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefundProcessedData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Refund amount, pre-formatted with currency.
    pub amount: String,
    /// Refund disbursement method label.
    pub refund_method: String,
    /// Transaction / reference number.
    pub transaction_reference: String,
}

/// Data for the refund rejected email (sent to the customer).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefundRejectedData {
    /// Customer first name.
    pub first_name: String,
    /// Order number.
    pub order_number: String,
    /// Refund amount, pre-formatted with currency.
    pub amount: String,
    /// Admin-provided rejection reason.
    pub reason: String,
}

/// Data for the refund requested email (sent to admin).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefundRequestedData {
    /// Order number.
    pub order_number: String,
    /// Customer email.
    pub customer_email: String,
    /// Refund amount, pre-formatted with currency.
    pub amount: String,
    /// Categorised reason.
    pub reason_category: String,
    /// Customer's free-form message.
    pub customer_message: String,
}

// ═══════════════════════════════════════════════════════════════
// TERA SETUP
// ═══════════════════════════════════════════════════════════════

/// All templates registered in one batch so Tera resolves `{% extends %}`
/// dependencies between base and children.
const RAW_TEMPLATES: &[(&str, &str)] = &[
    ("base", include_str!("../templates/base.html")),
    (
        template_names::ORDER_CONFIRMATION,
        include_str!("../templates/order_confirmation.html"),
    ),
    (
        template_names::PAYMENT_RECEIVED,
        include_str!("../templates/payment_received.html"),
    ),
    (
        template_names::PAYMENT_FAILED,
        include_str!("../templates/payment_failed.html"),
    ),
    (
        template_names::REFERRAL,
        include_str!("../templates/referral.html"),
    ),
    (
        template_names::ORDER_SHIPPED,
        include_str!("../templates/order_shipped.html"),
    ),
    (
        template_names::ORDER_DELIVERED,
        include_str!("../templates/order_delivered.html"),
    ),
    (
        template_names::CONTACT_NOTIFICATION,
        include_str!("../templates/contact_notification.html"),
    ),
    (
        template_names::SUBSCRIPTION_INVOICE,
        include_str!("../templates/subscription_invoice.html"),
    ),
    (
        template_names::SUBSCRIPTION_PAUSED,
        include_str!("../templates/subscription_paused.html"),
    ),
    (
        template_names::SUBSCRIPTION_CANCELLED,
        include_str!("../templates/subscription_cancelled.html"),
    ),
    (
        template_names::ABANDONED_CART,
        include_str!("../templates/abandoned_cart.html"),
    ),
    (
        template_names::REORDER_REMINDER_DIGEST,
        include_str!("../templates/reorder_reminder_digest.html"),
    ),
    (
        template_names::REVIEW_NUDGE,
        include_str!("../templates/review_nudge.html"),
    ),
    (
        template_names::INVOICE,
        include_str!("../templates/invoice.html"),
    ),
    (
        template_names::REFUND_APPROVED,
        include_str!("../templates/refund_approved.html"),
    ),
    (
        template_names::REFUND_PROCESSED,
        include_str!("../templates/refund_processed.html"),
    ),
    (
        template_names::REFUND_REJECTED,
        include_str!("../templates/refund_rejected.html"),
    ),
    (
        template_names::REFUND_REQUESTED,
        include_str!("../templates/refund_requested.html"),
    ),
];

/// # Errors
///
/// Returns an error if template parsing fails.
pub fn build_tera() -> Result<Tera> {
    let mut tera = Tera::default();
    // Enable Tera's built-in HTML auto-escape so user-controlled values
    // (e.g. `first_name`, `order_number` when it carries user input,
    // refund reason free-text, contact-form message body) cannot inject
    // raw HTML into outbound emails. Tera 1.x defaults to OFF for
    // backwards compatibility; we turn it on explicitly because every
    // `{{ var }}` here is potentially user-controlled.
    //
    // Literal HTML in templates (e.g. `<table>`, `<style>`, `<a class="btn">`)
    // is preserved as-is; only `{{ ... }}` expressions are escaped. The
    // `t()` function returns a `Value::String` and is therefore escaped
    // like any other expression.
    // Enable Tera's built-in HTML auto-escape for every template.
    // Tera 1.x determines auto-escape by checking if the template name
    // ends with any of the entries in `autoescape_suffixes`. Our templates
    // are registered with short names (`"order_confirmation"`, `"base"`, ...)
    // rather than paths, so we use the empty-string suffix — Tera's own
    // `one_off(autoescape: true)` uses the same trick internally. This
    // ensures user-controlled values (`first_name`, refund reason free-text,
    // contact-form message body) cannot inject raw HTML into outbound
    // emails. Literal HTML in templates (e.g. `<table>`, `<a class="btn">`)
    // is preserved as-is; only `{{ ... }}` expressions are escaped. The
    // `t()` function returns a `Value::String` and is therefore escaped
    // like any other expression.
    tera.autoescape_on(vec![""]);
    tera.add_raw_templates(RAW_TEMPLATES.iter().copied())
        .context("Failed to register email templates")?;
    // The `t()` Tera function performs i18n lookup and `{name}` substitution.
    // See [`crate::i18n`] for the catalog and fallback chain.
    tera.register_function("t", i18n::t_function());
    Ok(tera)
}

/// Cached Tera instance, built once on first access.
static CACHED_TERA: LazyLock<Tera> =
    LazyLock::new(|| build_tera().expect("Failed to parse email templates at startup"));

/// Format a shipping address JSON object into a multi-line string.
///
/// Accepts either the canonical backend keys (`line1`, `line2`, `city`,
/// `region`, `postal_code`, `country`) or the frontend checkout form keys
/// (`county`, `postcode`). Returns `None` when the input is missing or
/// contains no address components.
///
/// **Template contract** (kept in sync with the rendering rules below):
/// the returned string joins non-empty parts with `\n`. Templates rely on
/// `white-space: pre-line` (in `order_confirmation.html` and
/// `payment_received.html`) to render those newlines as real line breaks.
/// If the join character here changes, update the two templates in lockstep
/// — `pre-line` would silently collapse everything to one line, and
/// switching back to `| linebreaksbr` would re-trigger the
/// `<br>`-as-literal bug under Tera autoescape.
#[must_use]
pub fn format_shipping_address(address: Option<&serde_json::Value>) -> Option<String> {
    let obj = address?;
    let mut parts = Vec::new();

    let line1 = obj.get("line1").and_then(|v| v.as_str());
    let line2 = obj.get("line2").and_then(|v| v.as_str());
    let city = obj.get("city").and_then(|v| v.as_str());
    let region = obj
        .get("region")
        .or_else(|| obj.get("county"))
        .and_then(|v| v.as_str());
    let postal_code = obj
        .get("postal_code")
        .or_else(|| obj.get("postcode"))
        .and_then(|v| v.as_str());
    let country = obj.get("country").and_then(|v| v.as_str());

    for value in [line1, line2, city, region, postal_code, country] {
        if let Some(v) = value.filter(|s| !s.trim().is_empty()) {
            parts.push(v.trim().to_string());
        }
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

/// Map a raw payment-method identifier to a translation key that can be
/// passed into templates and resolved via the `t()` function.
#[must_use]
pub fn payment_method_key(method: &str) -> String {
    match method {
        "crypto" => "method_crypto",
        "gocardless" => "method_direct_debit",
        "stripe" | "niftipay" => "method_card",
        // NiftiPay is a card rail (card-to-crypto) — the customer pays by
        // card, so the existing translated card label is correct.
        "paypal" => "method_paypal",
        _ => {
            tracing::warn!(payment_method = %method, "Unknown payment method; falling back to bank_transfer label");
            "method_bank_transfer"
        }
    }
    .to_string()
}

/// Render a template with the given per-template data and brand-wide globals.
///
/// `data` is any `Serialize` value; its fields are exposed as top-level
/// variables in the template (e.g. `{{ first_name }}`). `globals` is
/// registered under the `global` key, so templates reference its fields
/// as `{{ global.brand_name }}` etc.
///
/// # Errors
///
/// Returns an error if the template doesn't exist or rendering fails.
pub fn render<T: Serialize>(
    template_name: &str,
    data: &T,
    globals: &EmailGlobals,
) -> Result<String> {
    let mut ctx =
        tera::Context::from_serialize(data).context("Failed to serialize template data")?;
    ctx.insert("global", globals);
    CACHED_TERA
        .render(template_name, &ctx)
        .context("Failed to render template")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_globals() -> EmailGlobals {
        EmailGlobals {
            brand_name: "Acme Peptides".into(),
            legal_name: "Acme Trade Ltd".into(),
            accent_color: "#2563eb".into(),
            logo_url: "https://cdn.example.com/logo.png".into(),
            footer_text: "Acme Trade Ltd — Research use only.".into(),
            company_number: "12345678".into(),
            registered_office: "1 Acme Way\nLondon\nEC1 1AA".into(),
            base_url: "https://acme.example.com".into(),
            payment_hint: "Pay using Bank Transfer, or Cryptocurrency.".into(),
            locale: "en".into(),
            contact_email: "info@acme.example.com".into(),
            terms_url: "https://acme.example.com/terms".into(),
            privacy_url: "https://acme.example.com/privacy".into(),
            refund_url: "https://acme.example.com/returns".into(),
            cookies_url: "https://acme.example.com/cookies".into(),
            nav_links: vec![
                EmailNavLink {
                    label: "Homepage".into(),
                    href: "/".into(),
                    url: "https://acme.example.com".into(),
                },
                EmailNavLink {
                    label: "Products".into(),
                    href: "/products".into(),
                    url: "https://acme.example.com/products".into(),
                },
                EmailNavLink {
                    label: "About".into(),
                    href: "/about".into(),
                    url: "https://acme.example.com/about".into(),
                },
                EmailNavLink {
                    label: "Blog".into(),
                    href: "/blog".into(),
                    url: "https://acme.example.com/blog".into(),
                },
            ],
            // M6 sentinel — same as `BrandConfig::default().localization.email_enabled_locales`.
            email_locale_allowlist: Arc::new(vec![
                "en".into(),
                "de".into(),
                "fr".into(),
                "sv".into(),
            ]),
            // Prefixing is exercised by dedicated `from_brand` tests below.
            locale_prefixed_urls: false,
            storefront_base_url: "https://acme.example.com".into(),
            raw_legal_paths: RawLegalPaths {
                terms: "/terms".into(),
                privacy: "/privacy".into(),
                refund: "/returns".into(),
                cookies: "/cookies".into(),
            },
            verifier_links: Vec::new(),
        }
    }

    #[test]
    fn build_tera_succeeds() {
        // Smoke test: verifies templates parse and base.html is loadable.
        build_tera().expect("templates must parse");
    }

    #[test]
    fn format_amount_normalises_scale_to_two_dp() {
        // Money must never leak trailing scale from arithmetic (e.g. promo
        // percentage division) into rendered emails: 195.3000 → "195.30".
        assert_eq!(
            super::format_amount(rust_decimal::Decimal::new(1_953_000, 4)),
            "195.30"
        );
        assert_eq!(
            super::format_amount(rust_decimal::Decimal::new(2_170_000, 4)),
            "217.00"
        );
        assert_eq!(super::format_amount(rust_decimal::Decimal::ZERO), "0.00");
        assert_eq!(
            super::format_amount(rust_decimal::Decimal::new(212_877, 2)),
            "2128.77"
        );
    }

    #[test]
    fn order_confirmation_renders_insurance_row_and_display_hint() {
        let globals = sample_globals();
        let data = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "order_date": "9 Jan 2026",
            "total": "195.30",
            "shipping": "0.00",
            "insurance_fee": "0.00",
            "insurance_selected": true,
            "subtotal": "195.30",
            "discount": "",
            "display_total_hint": "2128.77 SEK",
            "item_count": 1,
            "items": [],
            "order_token": "abc123",
            "wire_payment_url": "",
            "shipping_address": "",
            "payment_method_key": "method_crypto",
            "currency": "GBP",
        });
        let html =
            render("order_confirmation", &data, &globals).expect("order_confirmation must render");
        // Opted-in insurance renders the "Delivery protection" row, and the
        // display-currency hint sits next to the GBP total.
        assert!(
            html.contains("Delivery protection"),
            "insurance row missing from email: {html}"
        );
        assert!(
            html.contains("(≈ 2128.77 SEK)"),
            "display-currency hint missing from email: {html}"
        );

        // No hint for GBP-only orders.
        let mut gbp_data = data;
        gbp_data["display_total_hint"] = serde_json::json!("");
        let gbp_html = render("order_confirmation", &gbp_data, &globals)
            .expect("order_confirmation must render");
        assert!(
            !gbp_html.contains("(≈"),
            "GBP order must not show an approximation hint: {gbp_html}"
        );
    }

    #[test]
    #[test]
    fn order_confirmation_renders_verifier_links_when_configured() {
        let globals = EmailGlobals {
            verifier_links: vec![
                EmailNavLink {
                    label: "ThePeptideWatch audit".into(),
                    href: "https://thepeptidewatch.com/vendor/kingstonpeptides-com".into(),
                    url: "https://thepeptidewatch.com/vendor/kingstonpeptides-com".into(),
                },
                EmailNavLink {
                    label: "Trustpilot reviews".into(),
                    href: "https://uk.trustpilot.com/review/kingstonpeptides.com".into(),
                    url: "https://uk.trustpilot.com/review/kingstonpeptides.com".into(),
                },
            ],
            ..sample_globals()
        };
        let data = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "order_date": "9 Jan 2026",
            "total": "195.30",
            "shipping": "0.00",
            "insurance_fee": "",
            "insurance_selected": false,
            "subtotal": "195.30",
            "discount": "",
            "display_total_hint": "",
            "item_count": 1,
            "items": [],
            "order_token": "abc123",
            "wire_payment_url": "",
            "shipping_address": "",
            "payment_method_key": "method_crypto",
            "currency": "GBP",
        });
        let html =
            render("order_confirmation", &data, &globals).expect("order_confirmation must render");
        assert!(
            html.contains("Independent verification keeps us honest"),
            "verifier note missing: {html}"
        );
        assert!(
            html.contains("https://thepeptidewatch.com/vendor/kingstonpeptides-com")
                && html.contains("https://uk.trustpilot.com/review/kingstonpeptides.com"),
            "verifier links missing from email: {html}"
        );
    }

    #[test]
    fn order_confirmation_omits_verifier_note_when_unconfigured() {
        let globals = sample_globals(); // verifier_links: Vec::new()
        let data = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "order_date": "9 Jan 2026",
            "total": "195.30",
            "shipping": "0.00",
            "insurance_fee": "",
            "insurance_selected": false,
            "subtotal": "195.30",
            "discount": "",
            "display_total_hint": "",
            "item_count": 1,
            "items": [],
            "order_token": "abc123",
            "wire_payment_url": "",
            "shipping_address": "",
            "payment_method_key": "method_crypto",
            "currency": "GBP",
        });
        let html =
            render("order_confirmation", &data, &globals).expect("order_confirmation must render");
        assert!(
            !html.contains("Independent verification keeps us honest"),
            "verifier note must not render when no links are configured: {html}"
        );
    }

    fn order_confirmation_hides_insurance_row_when_not_selected() {
        let globals = sample_globals();
        let data = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "order_date": "9 Jan 2026",
            "total": "195.30",
            "shipping": "0.00",
            "insurance_fee": "0.00",
            "insurance_selected": false,
            "subtotal": "195.30",
            "discount": "",
            "display_total_hint": "",
            "item_count": 1,
            "items": [],
            "order_token": "abc123",
            "wire_payment_url": "",
            "shipping_address": "",
            "payment_method_key": "method_crypto",
            "currency": "GBP",
        });
        let html =
            render("order_confirmation", &data, &globals).expect("order_confirmation must render");
        assert!(
            !html.contains("Delivery protection"),
            "insurance row must be hidden when not selected: {html}"
        );
        // Free shipping renders as FREE, never "0.00 GBP".
        assert!(
            html.contains(">FREE<") || html.contains("FREE") && !html.contains("0.00 GBP"),
            "free shipping should render as FREE: {html}"
        );
    }

    #[test]
    fn order_confirmation_renders_promo_discount_row() {
        let globals = sample_globals();
        let data = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "order_date": "9 Jan 2026",
            "total": "83.27",
            "shipping": "0.00",
            "insurance_fee": "0.00",
            "insurance_selected": false,
            "subtotal": "97.97",
            "discount": "14.70",
            "display_total_hint": "",
            "item_count": 3,
            "items": [],
            "order_token": "abc123",
            "wire_payment_url": "",
            "shipping_address": "",
            "payment_method_key": "method_crypto",
            "currency": "GBP",
        });
        let html =
            render("order_confirmation", &data, &globals).expect("order_confirmation must render");
        assert!(
            html.contains("Promo Discount"),
            "promo discount row missing: {html}"
        );
        assert!(html.contains("-14.70 GBP"), "discount amount wrong: {html}");
        assert!(html.contains("97.97 GBP"), "subtotal missing: {html}");
    }

    #[test]
    fn order_shipped_omits_placeholder_tracking_when_missing() {
        let globals = sample_globals();
        let data = serde_json::json!({
            "first_name": "Alice",
            "order_number": "KP-20260101-0001",
            "carrier": "",
            "tracking_number": "",
            "tracking_url": "",
            "order_token": "abc123",
        });
        let html = render("order_shipped", &data, &globals).expect("order_shipped must render");
        assert!(
            !html.contains("TRACKING-PENDING"),
            "placeholder tracking must not render: {html}"
        );
        assert!(
            html.contains("tracking number will follow"),
            "missing-tracking note must render: {html}"
        );

        // With a real tracking number the tracking box + button render.
        let with_tracking = serde_json::json!({
            "first_name": "Alice",
            "order_number": "KP-20260101-0001",
            "carrier": "Royal Mail",
            "tracking_number": "RM123456789GB",
            "tracking_url": "https://track.royal_mail.com/RM123456789GB",
            "order_token": "abc123",
        });
        let html2 =
            render("order_shipped", &with_tracking, &globals).expect("order_shipped must render");
        assert!(
            html2.contains("RM123456789GB"),
            "real tracking number must render: {html2}"
        );
        assert!(
            html2.contains("Track Your Package"),
            "track button must render: {html2}"
        );
    }

    #[test]
    fn order_shipped_omits_track_button_when_url_missing() {
        let globals = sample_globals();
        // Tracking number present but no URL: the number renders, the
        // "Track Your Package" button must NOT render (it would otherwise
        // point at a broken/empty href).
        let data = serde_json::json!({
            "first_name": "Alice",
            "order_number": "KP-20260101-0001",
            "carrier": "Royal Mail",
            "tracking_number": "RM123456789GB",
            "tracking_url": "",
            "order_token": "abc123",
        });
        let html = render("order_shipped", &data, &globals).expect("order_shipped must render");
        assert!(
            html.contains("RM123456789GB"),
            "tracking number must render: {html}"
        );
        assert!(
            !html.contains("Track Your Package"),
            "track button must be hidden without a URL: {html}"
        );

        // Empty carrier must not render a blank "Carrier: " label.
        let no_carrier = serde_json::json!({
            "first_name": "Alice",
            "order_number": "KP-20260101-0001",
            "carrier": "",
            "tracking_number": "RM123456789GB",
            "tracking_url": "https://www.royalmail.com/track-your-item#/RM123456789GB",
            "order_token": "abc123",
        });
        let html2 = render("order_shipped", &no_carrier, &globals).expect("order_shipped renders");
        assert!(
            !html2.contains("Carrier:"),
            "blank carrier label must not render: {html2}"
        );
    }

    #[test]
    fn payment_received_renders_crypto_details() {
        let globals = sample_globals();
        let data = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "order_date": "9 Jan 2026",
            "coin": "BTC",
            "amount": "0.00042",
            "subtotal": "97.97",
            "promo_code": "",
            "promo_discount": "0.00",
            "subtotal_after_promo": "97.97",
            "shipping": "0.00",
            "gbp_total": "97.97",
            "currency": "GBP",
            "confirmations": 3,
            "order_token": "abc123",
            "items": [],
            "shipping_address": "",
            "payment_method_key": "method_crypto",
        });
        let html =
            render("payment_received", &data, &globals).expect("payment_received must render");
        assert!(
            html.contains("0.00042 BTC — 3 confirmation"),
            "crypto paid detail missing: {html}"
        );
        assert!(
            html.contains("Amount Paid"),
            "amount-paid label missing: {html}"
        );
    }

    #[test]
    fn payment_failed_template_renders() {
        let globals = sample_globals();
        let data = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "amount": "£97.97",
            "order_token": "abc123",
        });
        let html = render("payment_failed", &data, &globals).expect("payment_failed must render");
        // The apostrophe in the catalog text is auto-escaped to `&#x27;` by
        // Tera, so match on the apostrophe-free part of the sentence.
        assert!(
            html.contains("process your payment"),
            "failed-payment intro missing: {html}"
        );
        assert!(html.contains("Pay Now"), "retry CTA missing: {html}");
        assert!(html.contains("£97.97"), "failed amount missing: {html}");
    }

    #[test]
    fn referral_template_renders() {
        let globals = sample_globals();
        let data = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "referral_url": "https://kp.example.com/?ref=ABC123",
            "discount_percent": "10",
            "unsubscribe_url": "https://kp.example.com/api/v1/emails/unsubscribe?email=...",
        });
        let html = render("referral", &data, &globals).expect("referral must render");
        assert!(
            html.contains("referral link"),
            "referral share copy missing: {html}"
        );
        assert!(html.contains("?ref=ABC123"), "referral URL missing: {html}");
        assert!(
            html.contains("Unsubscribe"),
            "unsubscribe link missing: {html}"
        );
    }

    #[test]
    fn referral_template_omits_unsubscribe_when_empty() {
        let globals = sample_globals();
        let data = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "referral_url": "https://kp.example.com/?ref=ABC123",
            "discount_percent": "10",
            "unsubscribe_url": "",
        });
        let html = render("referral", &data, &globals).expect("referral must render");
        assert!(
            !html.contains("Unsubscribe"),
            "unsubscribe link rendered when url empty: {html}"
        );
    }

    #[test]
    fn refund_emails_guard_empty_optional_fields() {
        let globals = sample_globals();
        // Processed: no method, no reference -> no blank labels.
        let processed = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "amount": "£97.97",
            "refund_method": "",
            "transaction_reference": "",
        });
        let html =
            render("refund_processed", &processed, &globals).expect("refund_processed must render");
        assert!(!html.contains("Method:"), "blank method label: {html}");
        assert!(
            !html.contains("Reference:"),
            "blank reference label: {html}"
        );

        // Rejected: no reason -> no blank "Reason:" label.
        let rejected = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "amount": "£97.97",
            "reason": "",
        });
        let html2 =
            render("refund_rejected", &rejected, &globals).expect("refund_rejected must render");
        assert!(!html2.contains("Reason:"), "blank reason label: {html2}");

        // Approved: no instructions/timeline -> no empty sections.
        let approved = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "amount": "£97.97",
            "refund_method": "",
            "return_instructions": "",
            "timeline": "",
        });
        let html3 =
            render("refund_approved", &approved, &globals).expect("refund_approved must render");
        assert!(
            !html3.contains("Return Instructions"),
            "empty return-instructions section: {html3}"
        );
        assert!(
            !html3.contains("When will I receive my funds?"),
            "empty timeline section: {html3}"
        );
        assert!(
            !html3.contains("Refund method:"),
            "blank method label: {html3}"
        );
    }

    #[test]
    fn render_base_with_globals() {
        let globals = sample_globals();
        let data = serde_json::json!({});
        let html = render("base", &data, &globals).expect("base must render");
        assert!(html.contains("Acme Peptides"));
        assert!(html.contains("#2563eb"));
        // Tera 1.x's default `escape_html` escapes `/` to `&#x2F;` (an OWASP
        // hardening measure against javascript: URL attacks). The brand URL
        // is admin-controlled so the escaping is purely cosmetic — browsers
        // decode it back to `/` when following the link.
        assert!(
            html.contains("https:&#x2F;&#x2F;cdn.example.com&#x2F;logo.png"),
            "logo URL should be HTML-escaped in src attribute, got: {html}"
        );
        assert!(html.contains("Acme Trade Ltd"));
        assert!(html.contains("Company No. 12345678"));
        // Current year is interpolated by Tera's built-in now() filter.
        assert!(
            html.contains("&copy; 20"),
            "footer should contain a year marker"
        );
    }

    #[test]
    fn render_base_without_logo_uses_wordmark() {
        let mut globals = sample_globals();
        globals.logo_url = String::new();
        let data = serde_json::json!({});
        let html = render("base", &data, &globals).expect("base must render");
        assert!(
            html.contains("wordmark"),
            "should fall back to text wordmark"
        );
        assert!(!html.contains("<img"));
    }

    #[test]
    fn render_child_template_inherits_base() {
        let globals = sample_globals();
        let data = serde_json::json!({
            "first_name": "Jane",
            "order_number": "KP-20260101-0001",
            "order_date": "9 Jan 2026",
            "total": "10.00",
            "shipping": "3.00",
            "insurance": "",
            "insurance_fee": "2.50",
            "insurance_selected": true,
            "subtotal": "7.50",
            "discount": "",
            "display_total_hint": "",
            "item_count": 1,
            "items": [],
            "order_token": "abc123",
            "wire_payment_url": "",
            "shipping_address": "42 Wonderland\nLondon\nEC2 2BB",
            "payment_method_key": "method_crypto",
            "currency": "GBP",
        });
        let html =
            render("order_confirmation", &data, &globals).expect("order_confirmation must render");
        assert!(html.contains("Jane"));
        assert!(html.contains("KP-20260101-0001"));
        assert!(html.contains("Acme Peptides"));
    }

    /// Every template in `RAW_TEMPLATES` should at least *parse* and have its
    /// `{% extends %}` dependencies resolved by `build_tera`. This catches
    /// template-name typos and missing-block errors that the per-template
    /// tests wouldn't see until a runtime send.
    #[test]
    fn all_template_names_registered() {
        let tera = build_tera().expect("templates must parse");
        for (name, _) in RAW_TEMPLATES {
            assert!(
                tera.get_template(name).is_ok(),
                "Template `{name}` was not registered"
            );
        }
    }

    /// End-to-end test: render a synthetic template that uses the `t()` Tera
    /// function. Verifies (1) the function is correctly registered, (2) it
    /// reads from the static MESSAGES catalog, (3) `{name}` substitution
    /// works, and (4) XSS escaping is honoured by Tera's auto-escape.
    #[test]
    fn t_function_renders_translated_string() {
        let mut tera = build_tera().expect("templates must parse");
        tera.add_raw_template(
            "test_t",
            "<p>{{ t(key=\"greeting\", lang=\"en\", first_name=first_name) }}</p>",
        )
        .expect("add synthetic template");
        let data = serde_json::json!({ "first_name": "Alice" });
        let mut ctx = tera::Context::from_serialize(&data).unwrap();
        let globals = sample_globals();
        ctx.insert("global", &globals);
        let out = tera.render("test_t", &ctx).expect("render");
        assert!(
            out.contains("Hi Alice"),
            "expected rendered greeting, got: {out}"
        );
    }

    /// End-to-end test: a user-controlled value containing HTML/script
    /// characters is auto-escaped by Tera (XSS-safe for plain-text
    /// translations).
    #[test]
    fn t_function_auto_escapes_user_input() {
        let mut tera = build_tera().expect("templates must parse");
        tera.add_raw_template(
            "test_xss",
            "{{ t(key=\"greeting\", lang=\"en\", first_name=first_name) }}",
        )
        .expect("add synthetic template");
        let data = serde_json::json!({ "first_name": "<script>alert(1)</script>" });
        let mut ctx = tera::Context::from_serialize(&data).unwrap();
        let globals = sample_globals();
        ctx.insert("global", &globals);
        let out = tera.render("test_xss", &ctx).expect("render");
        assert!(
            out.contains("&lt;script&gt;"),
            "expected escaped HTML, got: {out}"
        );
        assert!(
            !out.contains("<script>"),
            "raw <script> should be escaped, got: {out}"
        );
    }

    /// End-to-end test: the base.html `<html lang>` reflects the
    /// `EmailGlobals.locale` field, so screen readers + browser language
    /// detection use the right language tag.
    #[test]
    fn base_html_lang_attribute_uses_global_locale() {
        let mut globals = sample_globals();
        globals.locale = "de".into();
        let data = serde_json::json!({});
        let html = render("base", &data, &globals).expect("base must render");
        assert!(
            html.contains(r#"<html lang="de">"#),
            "expected <html lang=\"de\"> in output, got: {html}"
        );
    }

    #[test]
    fn payment_hint_handles_empty_providers() {
        let cfg = PaymentConfig::default();
        let hint = payment_methods_hint(&cfg);
        assert!(!hint.is_empty());
    }

    #[test]
    fn payment_hint_dedupes_labels() {
        // wallid and fena both produce "Bank Transfer" — only one should appear.
        let mut cfg = PaymentConfig::default();
        cfg.providers
            .entry("wallid".to_string())
            .or_default()
            .enabled = true;
        cfg.providers.entry("fena".to_string()).or_default().enabled = true;
        let hint = payment_methods_hint(&cfg);
        // "Bank Transfer" should appear exactly once as a label (plus the
        // surrounding "Pay using ... or ...". wording).
        let occurrences = hint.matches("Bank Transfer").count();
        assert_eq!(occurrences, 1, "got hint: {hint}");
    }

    #[test]
    fn payment_hint_two_items_uses_plain_or() {
        // Two providers → "Pay using Bank Transfer or Cryptocurrency.",
        // no comma before "or" (a comma there reads like an afterthought).
        let mut cfg = PaymentConfig::default();
        cfg.providers
            .entry("wallid".to_string())
            .or_default()
            .enabled = true;
        cfg.providers
            .entry("crypto".to_string())
            .or_default()
            .enabled = true;
        let hint = payment_methods_hint(&cfg);
        assert_eq!(hint, "Pay using Bank Transfer or Cryptocurrency.");
    }

    /// `with_locale` passes through any locale listed in
    /// `email_locale_allowlist`. Verified at boot by
    /// `default_email_enabled_locales_is_m6_sentinel` in `brand_config.rs`.
    #[test]
    fn with_locale_passes_through_when_in_allowlist() {
        let globals = sample_globals();
        let result = globals.with_locale("de".to_string());
        assert_eq!(result.locale, "de");
    }

    /// `with_locale` falls back to the existing default locale when the
    /// requested locale is not in the allowlist. Catches regressions
    /// where someone forgets to add a newly-translated locale to
    /// `brand.email_enabled_locales` — the email should still render
    /// (in the brand default) instead of leaking the un-vetted strings
    /// via the catalog fall-through chain.
    #[test]
    fn with_locale_falls_back_when_not_in_allowlist() {
        let globals = sample_globals();
        let result = globals.with_locale("it".to_string());
        assert_eq!(
            result.locale, "en",
            "should preserve the brand default, not the requested locale",
        );
    }

    /// With prefixing enabled, `with_locale` rebases storefront/legal URLs onto
    /// the customer's locale segment; `base_url` stays unlocalized.
    #[test]
    fn with_locale_localizes_storefront_links_when_prefixed() {
        let mut brand = BrandConfig::default();
        brand.localization.locale_prefixed_urls = true;
        // `LegalConfig` derives `Default` (bypassing serde defaults) → empty paths.
        brand.legal.terms_url = "/terms".into();
        brand.legal.privacy_url = "/privacy".into();
        brand.legal.refund_url = "/returns".into();
        brand.legal.cookies_url = "/cookies".into();
        let globals =
            EmailGlobals::from_brand(&brand, "https://acme.example.com".into(), "en".into());

        let result = globals.with_locale("sv".to_string());

        assert_eq!(result.locale, "sv");
        assert_eq!(result.base_url, "https://acme.example.com");
        assert_eq!(
            result.storefront_base_url, "https://acme.example.com/sv",
            "storefront base should carry the customer locale segment",
        );
        assert!(
            result
                .nav_links
                .iter()
                .any(|l| l.url == "https://acme.example.com/sv/products"),
            "nav links should be re-resolved against the localized base: {:?}",
            result.nav_links,
        );
        assert_eq!(
            result.terms_url, "https://acme.example.com/sv/terms",
            "legal URLs should be re-resolved against the localized base",
        );
        assert_eq!(result.privacy_url, "https://acme.example.com/sv/privacy",);
        assert_eq!(result.refund_url, "https://acme.example.com/sv/returns",);
        assert_eq!(result.cookies_url, "https://acme.example.com/sv/cookies",);
    }

    /// With prefixing disabled, `with_locale` only swaps the locale — the
    /// pre-feature behavior.
    #[test]
    fn with_locale_leaves_urls_unlocalized_when_prefixing_disabled() {
        let mut brand = BrandConfig::default();
        brand.localization.locale_prefixed_urls = false;
        let globals =
            EmailGlobals::from_brand(&brand, "https://acme.example.com".into(), "en".into());

        let result = globals.with_locale("sv".to_string());

        assert_eq!(result.locale, "sv");
        assert_eq!(result.storefront_base_url, "https://acme.example.com");
        assert!(
            result
                .nav_links
                .iter()
                .any(|l| l.url == "https://acme.example.com/products"),
            "nav links should stay unlocalized when prefixing is disabled",
        );
    }

    /// A locale outside the allowlist is clamped to the brand default, and
    /// storefront URLs must follow the *clamped* locale — not the requested
    /// one. This is the invariant the worker relies on when building
    /// per-customer links (wire payment, tracking) from `storefront_base_url`.
    #[test]
    fn with_locale_urls_follow_clamped_locale_not_requested() {
        let mut brand = BrandConfig::default();
        brand.localization.locale_prefixed_urls = true;
        brand.legal.terms_url = "/terms".into();
        brand.legal.privacy_url = "/privacy".into();
        brand.legal.refund_url = "/returns".into();
        brand.legal.cookies_url = "/cookies".into();
        let globals =
            EmailGlobals::from_brand(&brand, "https://acme.example.com".into(), "en".into());

        // "it" is not in the allowlist (en/de/fr/sv) → clamped to "en".
        let result = globals.with_locale("it".to_string());

        assert_eq!(result.locale, "en");
        assert_eq!(
            result.storefront_base_url, "https://acme.example.com/en",
            "URL base must follow the clamped locale, not the requested one",
        );
        assert!(
            result
                .nav_links
                .iter()
                .any(|l| l.url == "https://acme.example.com/en/products"),
            "nav links must follow the clamped locale: {:?}",
            result.nav_links,
        );
        assert_eq!(result.terms_url, "https://acme.example.com/en/terms",);
    }

    /// Catalog-coverage test: render every child template with a
    /// comprehensive dummy context (locale=en). Every hardcoded English
    /// string now goes through `t()`, so any misspelled key surfaces as
    /// `"[key_name]"` in the output (per [`crate::i18n::lookup`]'s
    /// missing-in-both fallback). We assert no catalog key appears
    /// bracketed in any rendered template.
    ///
    /// Catches regressions like `badged_confirmed` instead of
    /// `badge_confirmed` before they reach a customer-facing send, and
    /// catches missing catalog additions at code-review time.
    ///
    /// Note: we do NOT assert `!html.contains('[')` because `base.html`
    /// contains literal `[if mso]` / `[endif]` in its MSO conditional
    /// comments — those always appear in every child render. The
    /// positive check (against actual catalog keys) is both stricter
    /// (catches every missing key, not just the first) and immune to
    /// that base.html detail.
    #[test]
    #[allow(clippy::too_many_lines)] // one row of dummy data per template
    fn every_template_renders_without_missing_translation_keys() {
        let globals = sample_globals();

        // Comprehensive dummy data covering every field any child template
        // references. Each key is intentional and unique to avoid duplicates
        // in the `serde_json::json!()` macro.
        let data = serde_json::json!({
            "first_name": "Alice",
            "order_number": "KP-20260101-0001",
            "order_date": "9 Jan 2026",
            "total": "10.00",
            "shipping": "3.00",
            "insurance": "",
            "insurance_fee": "2.50",
            "display_total_hint": "",
            "insurance_selected": true,
            "subtotal": "29.99",
            "discount": "",
            "due_date": "05 Aug 2026",
            "currency": "GBP",
            // Abandoned-cart recovery fields (rendered by abandoned_cart.html).
            "credit_amount": "4.50 GBP",
            "promo_code": "ABCDEFGH",
            "discount_percent": "15",
            "promo_expiry": "12 Sep 2026",
            // Referral fields (rendered by referral.html).
            "referral_url": "https://kp.example.com/?ref=ABC123",
            "unsubscribe_url": "https://kp.example.com/api/v1/emails/unsubscribe?email=a%40b.com&token=x",
            "item_count": 1,
            // Reorder-digest fields (rendered by reorder_reminder_digest.html).
            // One superset item so every item loop in every template renders.
            "more_label": "",
            "image_initial": "B",
            "last_ordered_label": "Last ordered 3 weeks ago",
            "items": [{
                "product_name": "BPC-157",
                "variant_name": "5mg vial",
                "product_slug": "bpc-157",
                "image_url": "",
                "image_initial": "B",
                "last_ordered_label": "Last ordered 3 weeks ago",
                "price": "29.99",
                "quantity": 1,
                "line_total": "29.99",
                "description": "BPC-157 (5mg vial)",
                "unit_price": "29.99"
            }],
            "order_token": "abc123",
            "wire_payment_url": "",
            "shipping_address": "42 Wonderland\nLondon\nEC2 2BB",
            "payment_method_key": "method_crypto",
            "coin": "BTC",
            "amount": "0.00012345",
            "gbp_total": "10.00",
            "confirmations": 6,
            "carrier": "Royal Mail",
            "tracking_number": "RM123456789GB",
            "tracking_url": "https://royalmail.com/track/RM123",
            "name": "Bob",
            "email": "bob@example.com",
            "subject": "Test subject",
            "message": "Test message body",
            "product_name": "BPC-157",
            "variant_name": "5mg vial",
            "cycle_number": 3,
            "quantity": 1,
            "price": "29.99",
            "resume_date": "",
            "product_slug": "bpc-157",
            "invoice_number": "INV-202601-00001",
            "invoice_date": "2026-01-09",
            "due_date": "2026-01-23",
            "seller_name": "Acme Peptides",
            "seller_legal_name": "Acme Trade Ltd",
            "seller_email": "info@acme.example.com",
            "seller_address": "1 Acme Way\nLondon\nEC1 1AA",
            "seller_company_number": "12345678",
            "buyer_name": "Alice Smith",
            "buyer_email": "alice@example.com",
            "buyer_address": "42 Wonderland\nLondon\nEC2 2BB",
            "subtotal": "29.99",
            "discount": "",
            "promo_code": "",
            "promo_discount": "0.00",
            "subtotal_after_promo": "29.99",
            "tax_rate": "0",
            "tax_amount": "0",
            "tax_display": "VAT",
            "currency": "GBP",
            "payment_method": "Card",
            "payment_status": "paid",
            "payment_status_label": "Paid",
            "disclaimer": "For research use only.",
            "terms_url": "https://acme.example.com/terms",
            "refund_method": "Original payment method",
            "return_instructions": "Please return items in original packaging.",
            "timeline": "5-7 working days",
            "transaction_reference": "REF-12345",
            "reason": "Changed mind",
            "customer_email": "alice@example.com",
            "reason_category": "Changed mind",
            "customer_message": "I no longer need this product.",
            "product_name": "Test Compound",
            "variant_name": "1g",
            "review_url": "https://acme.example.com/review/123",
            "unsubscribe_url": "https://acme.example.com/unsubscribe?t=test",
        });

        // Pre-compute the set of catalog keys to check. `i18n::lookup`
        // returns `"[{key}]"` for missing-in-both lookups, so any
        // catalog key that appears bracketed in the rendered output
        // means a `t()` call referenced it and the lookup fell through.
        let english_keys: Vec<String> = i18n::MESSAGES
            .get("en")
            .expect("English catalog must be present")
            .keys()
            .cloned()
            .collect();

        // Iterate over every child template. We include base in the loop now
        // because base.html uses `t()` for footer legal links (Terms, Privacy,
        // Returns, Cookies). Missing keys would surface as `[key]` in output.
        for (name, _) in RAW_TEMPLATES {
            let html = render(name, &data, &globals)
                .unwrap_or_else(|e| panic!("{name} failed to render: {e}"));
            for key in &english_keys {
                let missing_pattern = format!("[{key}]");
                assert!(
                    !html.contains(&missing_pattern),
                    "Template `{name}` contains missing-key fallback `{missing_pattern}`. \
                     Either a t() call references a key not in messages.json, or the catalog \
                     is missing this key. Output: {html}"
                );
            }
        }
    }

    /// Regression test for the abandoned-cart email's quantity/price mapping
    /// and the recovery-promo copy.
    ///
    /// The legacy `name|variant|qty|line_total` / `;;` string encoding swapped
    /// the quantity and line-total columns, so the email rendered the qty as
    /// the unit price and the line total as the qty. Structured rows killed
    /// the parsing; this test pins the *rendered output* so the mapping can
    /// never silently regress again. Also asserts the store-credit framing
    /// (code box, display-currency amount, expiry) and that the email is
    /// exclusively in the customer's display currency — no GBP, no
    /// conversion hint — with a cart-page CTA.
    #[test]
    fn abandoned_cart_renders_correct_quantities_and_recovery_copy() {
        let globals = sample_globals();
        // Amounts are pre-formatted by the worker in the customer's display
        // currency (here: SEK, en-locale formatting) — the template must
        // echo them verbatim without appending a currency code.
        let data = serde_json::json!({
            "first_name": "Alice",
            "order_number": "KP-20260812-0042",
            "total": "2128.77 SEK",
            "credit_amount": "319.32 SEK",
            "promo_code": "ABCDEFGH",
            "discount_percent": "15",
            "promo_expiry": "12 Sep 2026",
            "items": [{
                "product_name": "TB-500",
                "variant_name": "10mg vial",
                "price": "709.59 SEK",
                "quantity": 3,
                "line_total": "2128.77 SEK"
            }],
            "unsubscribe_url": ""
        });
        let html = render(template_names::ABANDONED_CART, &data, &globals)
            .expect("abandoned_cart template should render");

        // Qty-bug regression: qty 3, unit price 709.59, line total 2128.77 —
        // the old bug would have printed the line total as the qty and the
        // qty as the price.
        assert!(html.contains("<td>3</td>"), "qty cell wrong: {html}");
        assert!(html.contains("709.59 SEK"), "unit price missing: {html}");
        assert!(html.contains("2128.77 SEK"), "line total missing: {html}");
        // Total row shows the display-currency total only — no GBP, no
        // conversion hint.
        assert!(
            html.contains(">2128.77 SEK</td>"),
            "total row wrong: {html}"
        );
        assert!(!html.contains("GBP"), "GBP leaked into email: {html}");
        assert!(
            !html.contains("≈"),
            "conversion hint must not render: {html}"
        );

        // Store-credit framing: code box, localised amount, expiry.
        assert!(html.contains("ABCDEFGH"));
        assert!(html.contains("319.32 SEK"));
        assert!(html.contains("12 Sep 2026"));
        // CTA points at the cart page (not the order page). Tera auto-escape
        // renders `/` as `&#x2F;` in the href — browsers decode it back.
        assert!(
            html.contains(r#"href="https:&#x2F;&#x2F;acme.example.com/cart""#),
            "CTA must link to the cart page: {html}"
        );
        assert!(
            !html.contains("/order/"),
            "order-page CTA must be gone: {html}"
        );
        // No reservation promise — honest copy only.
        assert!(!html.contains("saved them for you"));
    }

    /// Regression test for the reorder digest revamp: loyalty-code box,
    /// product table with per-row links + display-currency prices, the
    /// "+N more" cap line, and the single "Claim our thanks" CTA. Pins the
    /// rendered output so the structure can never silently regress (e.g. a
    /// per-item CTA stack creeping back in).
    #[test]
    fn reorder_digest_renders_loyalty_code_and_product_table() {
        let globals = sample_globals();
        let data = serde_json::json!({
            "first_name": "Jane",
            "items": [{
                "product_name": "TB-500",
                "variant_name": "5mg vial",
                "product_slug": "tb-500",
                "image_url": "",
                "image_initial": "T",
                "price": "219,50 kr",
                "last_ordered_label": "Last ordered 3 weeks ago"
            }],
            "more_label": "+2 more favourites",
            "promo_code": "THANKYOU20",
            "discount_percent": "20",
            "promo_expiry": "12 Sep 2026",
            "unsubscribe_url": ""
        });
        let html = render(template_names::REORDER_REMINDER_DIGEST, &data, &globals)
            .expect("reorder digest template should render");

        // Loyalty gesture: code box, percent, expiry — all parametrised.
        assert!(html.contains("THANKYOU20"), "code missing: {html}");
        assert!(html.contains("20%"), "percent missing: {html}");
        assert!(html.contains("12 Sep 2026"), "expiry missing: {html}");
        // Product table: pre-rendered display-currency price + last-ordered
        // label echoed verbatim; whole row links to the product page.
        assert!(html.contains("219,50 kr"), "price missing: {html}");
        assert!(
            html.contains("Last ordered 3 weeks ago"),
            "last-ordered label missing: {html}"
        );
        assert!(
            html.contains(r#"href="https:&#x2F;&#x2F;acme.example.com/products/tb-500""#),
            "per-row product link missing: {html}"
        );
        // Image placeholder (no image_url → initial letter).
        assert!(
            html.contains(">T<"),
            "initial-letter placeholder missing: {html}"
        );
        // Cap line.
        assert!(
            html.contains("+2 more favourites"),
            "+N more line missing: {html}"
        );
        // ONE CTA to /products — no per-item reorder buttons.
        assert!(
            html.contains(r#"href="https:&#x2F;&#x2F;acme.example.com/products""#),
            "claim-CTA missing: {html}"
        );
        assert!(
            !html.contains("Reorder Now"),
            "legacy per-item button must be gone: {html}"
        );
    }

    /// Strict locale-parity test: every key in the English catalog must be
    /// present (non-empty) in every supported non-English locale. Catches
    /// translator omissions at code-review time — without this check,
    /// a missing translation silently falls back to the English value
    /// (per `i18n::lookup`'s known-locale fallback chain) and the
    /// email renders in English for that customer.
    ///
    /// `LOCALES` covers all 10 non-English locales (`de`, `fr`, `sv`,
    /// `da`, `es`, `fi`, `it`, `nl`, `no`, `pl`). Before the audit
    /// overhaul the non-English catalogs only carried a 97-key subset,
    /// so ~80 keys per locale silently fell back to English; this test
    /// enforces full parity going forward.
    #[test]
    fn email_catalog_parity() {
        const LOCALES: &[&str] = &["de", "fr", "sv", "da", "es", "fi", "it", "nl", "no", "pl"];

        let english = i18n::MESSAGES
            .get("en")
            .expect("English catalog must be present");

        for locale in LOCALES {
            // `for locale in LOCALES` (where `LOCALES: &[&str]`) yields
            // `locale: &&str`; deref once to get `&str` for `HashMap::get`
            // (which needs `String: Borrow<str>`).
            let catalog = i18n::MESSAGES
                .get(*locale)
                .unwrap_or_else(|| panic!("Locale `{locale}` missing from messages.json"));
            for key in english.keys() {
                let value = catalog.get(key).unwrap_or_else(|| {
                    panic!("Locale `{locale}` missing key `{key}` present in English")
                });
                assert!(
                    !value.is_empty(),
                    "Locale `{locale}` has empty value for key `{key}`"
                );
            }
        }
    }
}
