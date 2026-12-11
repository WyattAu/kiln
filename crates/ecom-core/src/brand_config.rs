//! Brand configuration — the typed contract between the engine and a brand.
//!
//! Every brand deployment provides a `brand.toml` file (or equivalent env vars)
//! that gets parsed into a [`BrandConfig`] at startup. The public subset is
//! served to the frontend via `GET /api/v1/tenant/config`.
//!
//! ## Design Principles
//!
//! 1. **Every field has a default** — a minimal `brand.toml` with just `name`
//!    and `domain` produces a working deployment.
//! 2. **Versioned** — the `schema_version` field enables future migrations.
//! 3. **Split public/server** — secrets never leak to the frontend.
//! 4. **Typed** — no `serde_json::Value` blobs; every field is a concrete type
//!    so the compiler catches config errors at build time.

use std::collections::HashMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

// ═══════════════════════════════════════════════════════════════
// ROOT CONFIG
// ═══════════════════════════════════════════════════════════════

/// Schema version for forward-compatible parsing.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// The complete brand configuration loaded at startup.
///
/// Parse from `brand.toml` or construct programmatically in the composition
/// root. The [`BrandConfig::public`] method extracts the frontend-safe subset.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrandConfig {
    /// Schema version — must be `CURRENT_SCHEMA_VERSION` or compatible.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,

    /// Brand identity, theme, and public-facing configuration.
    #[serde(default)]
    pub brand: BrandIdentity,

    /// Feature flags controlling which platform capabilities are active.
    #[serde(default)]
    pub features: FeatureFlags,

    /// Locale and internationalisation settings.
    #[serde(default)]
    pub localization: LocalizationConfig,

    /// Currency and pricing display.
    #[serde(default)]
    pub currency: CurrencyConfig,

    /// Payment method configuration.
    #[serde(default)]
    pub payments: PaymentConfig,

    /// Shipping configuration.
    #[serde(default)]
    pub shipping: ShippingConfig,

    /// Trade-services booking policy (services vertical).
    #[serde(default)]
    pub service: ServiceConfig,

    /// Contact information.
    #[serde(default)]
    pub contact: ContactInfo,

    /// Legal entities and regulatory text.
    #[serde(default)]
    pub legal: LegalConfig,

    /// SEO and social media metadata.
    #[serde(default)]
    pub seo: SeoConfig,

    /// Navigation structure.
    #[serde(default)]
    pub navigation: NavigationConfig,

    /// Email template branding.
    #[serde(default)]
    pub email: EmailBranding,

    /// Server-only secrets (never serialised to the frontend).
    #[serde(default)]
    pub server: ServerSecrets,

    /// Sitewide (codeless) promotions applied automatically at order
    /// creation. Absent when the brand configures none — never serialised
    /// to the frontend.
    #[serde(default)]
    pub promotions: Option<PromotionsConfig>,
}

/// Sitewide (codeless) promotions applied automatically at order creation.
///
/// Three layers, resolved in priority order at order time:
/// 1. An ACTIVE HOLIDAY from the calendar (`holidays`) — replaces the
///    standing ladder for its window (override semantics).
/// 2. The STANDING ladder (`standing`) — the always-on tiered discount.
/// 3. The legacy `black_friday` single rule (compatibility only; new
///    deployments express Black Friday as a holiday entry instead).
///
/// Typed promo CODES stack multiplicatively on top of whichever automatic
/// layer won (the owner's 2026-11-28 decision: codes apply on top — the
/// old winner-takes-all rule is retired).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PromotionsConfig {
    /// Black Friday sitewide offer (legacy single-rule shape).
    #[serde(default)]
    pub black_friday: Option<BlackFridayConfig>,
    /// Always-on tiered ladder outside holiday windows.
    #[serde(default)]
    pub standing: Option<StandingLadder>,
    /// Calendar-driven holiday overrides (recurring or one-off).
    #[serde(default)]
    pub holidays: Vec<HolidayPromotion>,
}

/// An always-on tiered ladder for non-holiday periods.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StandingLadder {
    /// Master switch.
    #[serde(default)]
    pub enabled: bool,
    /// The rungs (same shape as holiday rungs).
    #[serde(default)]
    pub tiers: Vec<BlackFridayTier>,
    /// Storefront label (e.g. `"Member savings"`).
    #[serde(default)]
    pub label: Option<String>,
}

/// A calendar holiday promotion.
///
/// Recurring by fixed date or nth-weekday anchor, or one-off via explicit
/// `starts_at`/`ends_at`. When active, the holiday's tiers REPLACE the
/// standing ladder (override, not stack) and typed promo codes stack
/// multiplicatively on top.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HolidayPromotion {
    /// Stable identifier (e.g. `"black-friday"`).
    pub id: String,
    /// Storefront name (e.g. `"Black Friday"`).
    #[serde(default)]
    pub name: String,
    /// Master switch.
    #[serde(default)]
    pub enabled: bool,
    /// Higher wins when two holidays overlap (e.g. BF over Thanksgiving-week).
    #[serde(default)]
    pub priority: u32,
    /// Recurrence rule. Omit when `starts_at`/`ends_at` pin a one-off window.
    #[serde(default)]
    pub recurrence: Option<Recurrence>,
    /// One-off window start (RFC 3339). Takes precedence over `recurrence`.
    #[serde(default)]
    pub starts_at: Option<String>,
    /// One-off window end (RFC 3339, inclusive).
    #[serde(default)]
    pub ends_at: Option<String>,
    /// For recurring rules: days before the anchor date the window opens
    /// (e.g. `2` = the offer starts two days ahead of the holiday).
    #[serde(default)]
    pub window_days_before: u32,
    /// For recurring rules: how many days the window stays open.
    #[serde(default = "default_window_days")]
    pub duration_days: u32,
    /// The ladder this holiday offers (highest qualifying rung wins).
    #[serde(default)]
    pub tiers: Vec<BlackFridayTier>,
}

const fn default_window_days() -> u32 {
    1
}

/// Recurrence rule for a holiday anchor date.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Recurrence {
    /// A fixed calendar day every year (e.g. Halloween, month 10 day 31).
    Fixed {
        /// Month of the anchor (1-12).
        month: u32,
        /// Day of the anchor month (1-31).
        day: u32,
    },
    /// The `week`th `weekday` of `month` (e.g. US Thanksgiving: 4th
    /// Thursday of November). `week` counts forward from the first of the
    /// month; `5` means "last occurrence" when the month has a fifth.
    NthWeekday {
        /// Month of the anchor (1-12).
        month: u32,
        /// Which occurrence (1-5; 5 = last in month).
        week: u32,
        /// Weekday number, Monday=1 .. Sunday=7 (chrono numbering).
        weekday: u32,
    },
}

/// A single sitewide percentage-off promotion with a spend threshold and expiry.
///
/// Fail-closed defaults: unless `enabled` is explicitly `true` with a future
/// `ends_at`, the rule function returns zero (see `crate::promotions`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BlackFridayConfig {
    /// Stable identifier (e.g. `"black-friday-2026-11"`).
    #[serde(default)]
    pub id: String,
    /// Master switch — `false` (the default) disables the offer with no code change.
    #[serde(default)]
    pub enabled: bool,
    /// Minimum pre-discount merchandise subtotal, in minor units (pence).
    #[serde(default)]
    pub threshold_pence: u64,
    /// Percentage off the qualifying subtotal (e.g. `50`).
    #[serde(default)]
    pub discount_percent: u32,
    /// RFC 3339 instant; the offer applies at or before this instant.
    #[serde(default)]
    pub ends_at: String,
    /// Progressive spend ladder (optional). When non-empty, the HIGHEST
    /// tier whose `min_subtotal_pence` is at or below the order's
    /// merchandise subtotal wins, and `threshold_pence`/`discount_percent`
    /// above are ignored. Tiers make the offer progressive: bigger baskets
    /// unlock bigger discounts plus per-tier perks (free shipping,
    /// post-payment credit back — the credit itself is granted by the
    /// binary's `PaymentConfirmed` hook, never by order math).
    #[serde(default)]
    pub tiers: Vec<BlackFridayTier>,
}

/// One rung of the progressive spend ladder (`[promotions.black_friday.tiers]`).
///
/// A tier qualifies when the order's merchandise subtotal (minor units) is
/// at or above `min_subtotal_pence`; among qualifying tiers the highest
/// `min_subtotal_pence` wins — bigger spend always lands on the better rung.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlackFridayTier {
    /// Qualifying merchandise subtotal, in minor units (pence).
    #[serde(default)]
    pub min_subtotal_pence: u64,
    /// Percentage off the qualifying subtotal (e.g. `55`).
    #[serde(default)]
    pub discount_percent: u32,
    /// Waive the flat-table shipping fee for orders landing on this rung.
    #[serde(default)]
    pub free_shipping: bool,
    /// Post-payment store-credit percentage of the qualifying subtotal
    /// (e.g. `5` = 5% back). Granted by the binary hook after payment
    /// confirmation; order math ignores it.
    #[serde(default)]
    pub credit_back_percent: u32,
    /// Storefront label shown on the discount bar (e.g. `"Gold"`).
    #[serde(default)]
    pub label: Option<String>,
}

/// Default schema version.
const fn default_schema_version() -> u32 {
    CURRENT_SCHEMA_VERSION
}

impl BrandConfig {
    /// Extract the public-safe subset for the `/api/v1/tenant/config` endpoint.
    ///
    /// Strips all secrets, API keys, and internal endpoints.
    #[must_use]
    pub fn public(&self) -> PublicBrandConfig {
        PublicBrandConfig {
            schema_version: self.schema_version,
            brand: self.brand.clone(),
            theme: self.brand.theme.clone(),
            features: self.features.clone(),
            localization: self.localization.clone(),
            currency: self.currency.clone(),
            payments: self.payments.public(),
            shipping: self.shipping.clone(),
            contact: self.contact.clone(),
            legal: self.legal.clone(),
            seo: self.seo.clone(),
            navigation: self.navigation.clone(),
            email: self.email.clone(),
        }
    }

    /// Create a minimal default config (used in tests and as fallback).
    #[must_use]
    pub fn minimal(name: &str, domain: &str) -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            brand: BrandIdentity {
                name: name.to_string(),
                domain: domain.to_string(),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

impl Default for BrandConfig {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            brand: BrandIdentity::default(),
            features: FeatureFlags::default(),
            localization: LocalizationConfig::default(),
            currency: CurrencyConfig::default(),
            payments: PaymentConfig::default(),
            service: ServiceConfig::default(),
            shipping: ShippingConfig::default(),
            contact: ContactInfo::default(),
            legal: LegalConfig::default(),
            seo: SeoConfig::default(),
            navigation: NavigationConfig::default(),
            email: EmailBranding::default(),
            server: ServerSecrets::default(),
            promotions: None,
        }
    }
}

// ═══════════════════════════════════════════════════════════════
// BRAND IDENTITY
// ═══════════════════════════════════════════════════════════════

/// Brand name, domain, logos, and visual theme.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BrandIdentity {
    /// Display name shown in the header, emails, and browser title.
    pub name: String,

    /// Primary domain (e.g., `kingstonpeptides.com`).
    pub domain: String,

    /// Alternative domain(s) that redirect to the primary.
    #[serde(default)]
    pub alternate_domains: Vec<String>,

    /// Legal entity name (for terms, invoices, privacy policy).
    #[serde(default)]
    pub legal_name: String,

    /// Short tagline shown in the hero or meta description.
    #[serde(default)]
    pub tagline: String,

    /// Logo URLs (absolute or root-relative paths).
    #[serde(default)]
    pub logos: LogoSet,

    /// Colour palette as CSS custom properties.
    #[serde(default)]
    pub theme: ThemeConfig,

    /// Short prefix for order numbers (e.g. "HB", "KP"). Defaults to
    /// "ORD" so commerce-only brands don't leak a name.
    #[serde(default = "default_order_prefix")]
    pub order_prefix: String,

    /// Favicon set.
    #[serde(default)]
    pub favicon: FaviconConfig,
}

/// Logo variants for different contexts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogoSet {
    /// Full logo with wordmark (header, emails).
    #[serde(default)]
    pub with_text: String,

    /// Icon-only mark (favicon, app icons, footer).
    #[serde(default)]
    pub icon_only: String,

    /// White/reversed version for dark backgrounds.
    #[serde(default)]
    pub reversed: String,
}

impl Default for LogoSet {
    fn default() -> Self {
        Self {
            with_text: "/logo-withtext.svg".to_string(),
            icon_only: "/logo-icon.svg".to_string(),
            reversed: "/logo-reversed.svg".to_string(),
        }
    }
}

/// Colour palette and typography tokens.
///
/// Each colour is a hex string (e.g., `"#3b82f6"`). The frontend applies these
/// as CSS custom properties at runtime.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeConfig {
    /// Primary brand colour scale (50 = lightest, 900 = darkest).
    #[serde(default = "default_primary_palette")]
    pub primary_palette: ColorPalette,

    /// Surface/neutral colour scale.
    #[serde(default = "default_surface_palette")]
    pub surface_palette: ColorPalette,

    /// Sans-serif font family stack.
    #[serde(default = "default_font_sans")]
    pub font_sans: String,

    /// Serif font family stack (for headings, if desired).
    #[serde(default = "default_font_serif")]
    pub font_serif: String,

    /// Base border-radius in rem (controls overall "roundness").
    #[serde(default = "default_border_radius")]
    pub border_radius: String,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            primary_palette: default_primary_palette(),
            surface_palette: default_surface_palette(),
            font_sans: default_font_sans(),
            font_serif: default_font_serif(),
            border_radius: default_border_radius(),
        }
    }
}

/// A 10-step colour palette (50 through 900).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColorPalette {
    /// Lightest tint.
    #[serde(rename = "50")]
    pub c50: String,
    /// Light tint.
    #[serde(rename = "100")]
    pub c100: String,
    /// Lighter tint.
    #[serde(rename = "200")]
    pub c200: String,
    /// Medium-light tint.
    #[serde(rename = "300")]
    pub c300: String,
    /// Medium tint.
    #[serde(rename = "400")]
    pub c400: String,
    /// Base colour.
    #[serde(rename = "500")]
    pub c500: String,
    /// Medium-dark shade.
    #[serde(rename = "600")]
    pub c600: String,
    /// Dark shade.
    #[serde(rename = "700")]
    pub c700: String,
    /// Darker shade.
    #[serde(rename = "800")]
    pub c800: String,
    /// Darkest shade.
    #[serde(rename = "900")]
    pub c900: String,
}

fn default_primary_palette() -> ColorPalette {
    ColorPalette {
        c50: "#eff6ff".to_string(),
        c100: "#dbeafe".to_string(),
        c200: "#bfdbfe".to_string(),
        c300: "#93c5fd".to_string(),
        c400: "#60a5fa".to_string(),
        c500: "#3b82f6".to_string(),
        c600: "#2563eb".to_string(),
        c700: "#1d4ed8".to_string(),
        c800: "#1e40af".to_string(),
        c900: "#1e3a8a".to_string(),
    }
}

fn default_surface_palette() -> ColorPalette {
    ColorPalette {
        c50: "#f9fafb".to_string(),
        c100: "#f3f4f6".to_string(),
        c200: "#e5e7eb".to_string(),
        c300: "#d1d5db".to_string(),
        c400: "#9ca3af".to_string(),
        c500: "#6b7280".to_string(),
        c600: "#4b5563".to_string(),
        c700: "#374151".to_string(),
        c800: "#1f2937".to_string(),
        c900: "#111827".to_string(),
    }
}

fn default_font_sans() -> String {
    "\"Inter Variable\", ui-sans-serif, system-ui, sans-serif".to_string()
}

fn default_font_serif() -> String {
    "\"Playfair Display Variable\", ui-serif, Georgia, serif".to_string()
}

fn default_border_radius() -> String {
    "0.5rem".to_string()
}

fn default_order_prefix() -> String {
    "ORD".to_string()
}

/// Favicon configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaviconConfig {
    /// Standard favicon (32x32 or ICO).
    #[serde(default = "default_favicon")]
    pub standard: String,

    /// Apple touch icon (180x180).
    #[serde(default = "default_apple_touch")]
    pub apple_touch: String,

    /// PWA manifest icon (512x512).
    #[serde(default = "default_pwa_icon")]
    pub pwa_512: String,
}

impl Default for FaviconConfig {
    fn default() -> Self {
        Self {
            standard: default_favicon(),
            apple_touch: default_apple_touch(),
            pwa_512: default_pwa_icon(),
        }
    }
}

fn default_favicon() -> String {
    "/favicon.ico".to_string()
}

fn default_apple_touch() -> String {
    "/apple-touch-icon.png".to_string()
}

fn default_pwa_icon() -> String {
    "/pwa-512x512.png".to_string()
}

// ═══════════════════════════════════════════════════════════════
// FEATURE FLAGS
// ═══════════════════════════════════════════════════════════════

/// Platform capability toggles.
///
/// These represent the *compiled defaults*. An admin can override any of
/// these at runtime via the feature-management panel (stored in the
/// `feature_overrides` table). See `FeatureFlagEntry` for the catalog
/// metadata (category, description) used by the admin UI.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeatureFlags {
    // ── Core commerce ──────────────────────────────────────────────
    /// Customer accounts (login, order history, saved addresses).
    #[serde(default = "default_true")]
    pub customer_accounts: bool,

    /// Product reviews and ratings.
    #[serde(default = "default_true")]
    pub reviews: bool,

    /// Subscription / recurring billing.
    #[serde(default = "default_true")]
    pub subscriptions: bool,

    /// Batch tracking and COA certificates (pharma-specific).
    #[serde(default = "default_true")]
    pub batch_tracking: bool,

    /// Analytics dashboard for admins.
    #[serde(default = "default_true")]
    pub analytics: bool,

    /// Blog / content marketing system.
    #[serde(default = "default_true")]
    pub blog: bool,

    /// Customer wishlist (save products for later).
    #[serde(default = "default_true")]
    pub wishlist: bool,

    /// Side-by-side product comparison table.
    #[serde(default = "default_true")]
    pub product_comparison: bool,

    /// Customer-initiated refund requests with SLA tracking.
    #[serde(default = "default_true")]
    pub refunds: bool,

    /// B2B purchase orders and invoicing.
    #[serde(default = "default_true")]
    pub b2b_orders: bool,

    // ── Payments ───────────────────────────────────────────────────
    /// Cryptocurrency payments (BTC, ETH, SOL, etc.).
    #[serde(default = "default_true")]
    pub crypto_payments: bool,

    /// `GoCardless` Instant Bank Pay (open banking).
    #[serde(default = "default_true")]
    pub gocardless_ibp: bool,

    /// `GoCardless` Direct Debit.
    #[serde(default)]
    pub gocardless: bool,

    /// Stripe credit/debit card payments.
    #[serde(default)]
    pub stripe_payments: bool,

    /// Age verification gate on product pages (MHRA remediation step 4:
    /// research-use-only goods must not transact with unverified
    /// visitors). Storefront renders an interstitial when true; consent
    /// is session-scoped.
    #[serde(default)]
    pub age_gate: bool,

    // ── Marketing & growth ────────────────────────────────────────
    /// Loyalty / points program (earn on purchases, redeem for discounts).
    #[serde(default)]
    pub loyalty_program: bool,

    /// Abandoned cart recovery emails.
    #[serde(default = "default_true")]
    pub abandoned_cart: bool,

    /// Predictive reorder reminder emails.
    #[serde(default = "default_true")]
    pub reorder_reminders: bool,

    /// Server-side conversion API tracking (Meta/TikTok/Google CAPI).
    #[serde(default)]
    pub capi_tracking: bool,

    // ── Operations & compliance ───────────────────────────────────
    /// Automated order fraud detection and screening.
    #[serde(default)]
    pub fraud_detection: bool,

    /// Stock-based dynamic pricing engine.
    #[serde(default = "default_true")]
    pub dynamic_pricing: bool,

    /// Regulatory compliance scanning (ECHA API for CAS numbers).
    #[serde(default = "default_true")]
    pub regulatory_scanner: bool,

    /// GDPR data export and erasure endpoints.
    #[serde(default = "default_true")]
    pub gdpr_tools: bool,

    /// Trade-services vertical: quotes, jobs, resource scheduling and
    /// self-service booking (`ops-service` crate). Also requires the
    /// `service` Cargo feature at compile time — an on flag in a
    /// service-less build still 404s.
    #[serde(default)]
    pub service_ops: bool,

    /// Require 18+ / research-use-only / terms consent on order creation
    /// (the research-chemicals legal posture). Consulted ONLY when
    /// `food_ops` is off, and defaults ON so an engine bump can never
    /// silently strip an existing brand's legal gate — ordinary-commerce
    /// brands set this `false` in brand.toml to opt out.
    #[serde(default = "default_true")]
    pub research_use_consent: bool,

    // ── Payment expansion ──────────────────────────────────────────
    /// `PayPal` Smart Buttons payment.
    #[serde(default)]
    pub paypal_payments: bool,

    /// `Wallid` open banking payments.
    #[serde(default)]
    pub wallid_payments: bool,
    /// Revolut payment-link rail for countries not served by Fena (UK) or
    /// Wallid (EUR6). Gated: GB and the Wallid EUR6 cannot use Revolut.
    #[serde(default)]
    pub revolut_payments: bool,

    /// `NiftiPay` card-to-crypto rail: the customer pays by card at the
    /// `NiftiPay` hosted checkout; the provider converts to crypto and
    /// settles to the merchant's configured crypto invoice flow.
    /// Availability is driven by `NIFTIPAY_API_KEY` being configured.
    #[serde(default)]
    pub niftipay_payments: bool,

    /// Apple Pay / Google Pay via Stripe Payment Request.
    #[serde(default)]
    pub apple_google_pay: bool,

    // ── Growth & operations ───────────────────────────────────────
    /// Bulk quantity-based pricing tiers.
    #[serde(default)]
    pub bulk_pricing: bool,

    /// Customer groups (retail, wholesale, VIP) with group-specific pricing.
    #[serde(default)]
    pub customer_groups: bool,

    /// Email marketing platform sync (Resend Audiences / Klaviyo).
    #[serde(default)]
    pub email_marketing: bool,

    /// RAG technical support copilot (pgvector + embeddings).
    #[serde(default)]
    pub rag_copilot: bool,

    /// Affiliate / referral program (?ref= attribution + commissions).
    #[serde(default)]
    pub affiliate_program: bool,

    /// Customer testimonials on homepage and product pages.
    #[serde(default = "default_true")]
    pub testimonials: bool,

    /// Cinematic hero imagery on homepage.
    #[serde(default = "default_true")]
    pub hero_imagery: bool,

    /// Expandable FAQ section on product pages.
    #[serde(default = "default_true")]
    pub product_faqs: bool,

    /// Faceted product filters (price, mass, sort).
    #[serde(default = "default_true")]
    pub faceted_filters: bool,

    /// Sticky add-to-cart bar on mobile product pages.
    #[serde(default = "default_true")]
    pub sticky_mobile_cart: bool,

    /// Quality assurance / testing information page.
    #[serde(default = "default_true")]
    pub quality_page: bool,

    /// Social proof counters ("X orders this month") on product pages.
    #[serde(default = "default_true")]
    pub social_proof: bool,

    /// Press / media logo bar on homepage.
    #[serde(default)]
    pub press_bar: bool,

    /// Responsive image CDN with AVIF/WebP conversion.
    #[serde(default = "default_true")]
    pub image_cdn: bool,

    /// Express checkout (Apple Pay / Google Pay via Stripe).
    #[serde(default)]
    pub express_checkout: bool,

    /// Single-page checkout — delivery, payment and pay on one page
    /// instead of the three-step wizard. Rollout kill switch: flipping
    /// it off returns the wizard with no deploy or migration.
    #[serde(default)]
    pub checkout_single_page: bool,

    /// Solubility data display on product pages.
    #[serde(default = "default_true")]
    pub solubility_data: bool,

    /// SDS (Safety Data Sheet) download links.
    #[serde(default = "default_true")]
    pub sds_download: bool,

    /// `PubChem` compound cross-reference links.
    #[serde(default = "default_true")]
    pub pubchem_links: bool,

    /// Product video player on product pages.
    #[serde(default = "default_true")]
    pub product_videos: bool,

    // ── Food & operations vertical (takeaway / delivery / vending /
    //    lockers) — default-off for every existing brand; gates the
    //    ops-* crates and their routes, migrations, and workers. ─────
    /// Master gate for the food-ops vertical (real-time ordering,
    /// dispatch, devices). Off for all commerce-only brands.
    #[serde(default)]
    pub food_ops: bool,

    /// Takeaway menu features: daypart menus, prep-time quotes,
    /// item 86'ing.
    #[serde(default)]
    pub food_takeaway: bool,

    /// Last-mile delivery: dispatch board, rider tracking, zones/ETA.
    #[serde(default)]
    pub food_delivery: bool,

    /// Vending machine fleet: device telemetry, per-slot stock,
    /// remote vend commands.
    #[serde(default)]
    pub food_vending: bool,

    /// Food lockers: slot booking, access codes, dwell tracking.
    #[serde(default)]
    pub food_lockers: bool,

    /// Group ordering: shared baskets with per-participant items and a
    /// single placed order per session (Wave F1). Marketplace food
    /// feature — off for commerce-only brands.
    #[serde(default)]
    pub group_order: bool,

    /// Optional orderable-hours window for licensing regimes that cap
    /// trading hours (e.g. an interim "11:00–23:00" food licence).
    /// Format `"HH:MM-HH:MM"` in the deployment's local time; empty =
    /// 24/7 ordering (current behavior). Enforced in `create_order`.
    #[serde(default)]
    pub order_hours: String,

    /// Multi-vendor marketplace mode (third-party sellers onboard onto
    /// this deployment with commission splits).
    #[serde(default)]
    pub vendor_marketplace: bool,

    // ── Deprecated (retained for backward compat) ────────────────
    /// FENA bank transfer payments (deprecated — replaced by `GoCardless` IBP).
    #[serde(default)]
    pub fena: bool,
}

impl Default for FeatureFlags {
    fn default() -> Self {
        Self {
            // Core commerce
            customer_accounts: true,
            reviews: true,
            subscriptions: true,
            batch_tracking: true,
            analytics: true,
            blog: true,
            wishlist: true,
            product_comparison: true,
            refunds: true,
            b2b_orders: true,
            // Payments
            crypto_payments: true,
            gocardless_ibp: true,
            gocardless: false,
            stripe_payments: false,
            age_gate: false,
            // Marketing & growth
            loyalty_program: false,
            abandoned_cart: true,
            reorder_reminders: true,
            capi_tracking: false,
            // Operations & compliance
            fraud_detection: false,
            dynamic_pricing: true,
            regulatory_scanner: true,
            gdpr_tools: true,
            // Trade-services vertical: off for every commerce/food brand.
            service_ops: false,
            // Legal consent posture: default ON (fail closed) — see the
            // field doc. Ordinary-commerce brands opt out in brand.toml.
            research_use_consent: true,
            // Payment expansion (all OFF)
            paypal_payments: false,
            wallid_payments: false,
            revolut_payments: false,
            niftipay_payments: false,
            apple_google_pay: false,
            // Growth & operations (all OFF)
            bulk_pricing: false,
            customer_groups: false,
            email_marketing: false,
            rag_copilot: false,
            affiliate_program: false,
            // New UX features — default ON (can be toggled off via admin)
            testimonials: true,
            hero_imagery: true,
            product_faqs: true,
            faceted_filters: true,
            sticky_mobile_cart: true,
            quality_page: true,
            social_proof: true,
            press_bar: false,
            image_cdn: true,
            express_checkout: false,
            checkout_single_page: false,
            solubility_data: true,
            sds_download: true,
            pubchem_links: true,
            product_videos: true,
            // Food-ops vertical: off for every commerce-only brand.
            food_ops: false,
            food_takeaway: false,
            food_delivery: false,
            food_vending: false,
            food_lockers: false,
            group_order: false,
            order_hours: String::new(),
            vendor_marketplace: false,
            // Deprecated
            fena: false,
        }
    }
}

/// Serde default helper: returns `true`.
const fn default_true() -> bool {
    true
}

// ═══════════════════════════════════════════════════════════════
// FEATURE CATALOG (for admin panel)
// ═══════════════════════════════════════════════════════════════

/// Categories for organizing features in the admin panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureCategory {
    /// Core store functionality.
    Commerce,
    /// Payment processing options.
    Payments,
    /// Customer acquisition and retention.
    Marketing,
    /// Back-office automation and compliance.
    Operations,
}

/// Metadata for a single feature flag, used by the admin panel to render
/// the feature management UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeatureCatalogEntry {
    /// The field name in `FeatureFlags` (e.g., `"stripe_payments"`).
    pub key: &'static str,
    /// Human-readable label for the toggle.
    pub label: &'static str,
    /// Short description of what the feature does.
    pub description: &'static str,
    /// Category for grouping in the admin UI.
    pub category: FeatureCategory,
    /// Whether this feature requires additional configuration (API keys, etc.)
    /// before it can be enabled.
    pub requires_config: bool,
}

/// The complete catalog of all platform features.
///
/// This is the single source of truth for feature metadata. The admin panel
/// iterates over this to render toggle switches.
pub const FEATURE_CATALOG: &[FeatureCatalogEntry] = &[
    // ── Compliance ────────────────────────────────────────────────
    FeatureCatalogEntry {
        key: "age_gate",
        label: "Age Verification Gate",
        description: "18+ confirmation interstitial on product pages (MHRA remediation step 4 for research-use-only goods)",
        category: FeatureCategory::Operations,
        requires_config: false,
    },
    // ── Commerce ──────────────────────────────────────────────────
    FeatureCatalogEntry {
        key: "customer_accounts",
        label: "Customer Accounts",
        description: "Login, order history, saved addresses",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "reviews",
        label: "Product Reviews",
        description: "Customer reviews and ratings with admin moderation",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "subscriptions",
        label: "Subscriptions",
        description: "Recurring billing with GoCardless Direct Debit",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "batch_tracking",
        label: "Batch Tracking & COA",
        description: "Lot/batch tracking with certificate of analysis uploads",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "analytics",
        label: "Analytics Dashboard",
        description: "Revenue charts, conversion funnel, forecasting",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "blog",
        label: "Blog / Content",
        description: "Content marketing with SEO-optimised blog posts",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "wishlist",
        label: "Wishlist",
        description: "Customers can save products for later",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "product_comparison",
        label: "Product Comparison",
        description: "Side-by-side specification comparison table",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "refunds",
        label: "Customer Refunds",
        description: "Self-service refund requests with SLA tracking",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "b2b_orders",
        label: "B2B Purchase Orders",
        description: "Business purchase orders with invoicing",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    // ── Payments ──────────────────────────────────────────────────
    FeatureCatalogEntry {
        key: "crypto_payments",
        label: "Cryptocurrency",
        description: "BTC, ETH, SOL and 4+ coins across 20+ networks",
        category: FeatureCategory::Payments,
        requires_config: true,
    },
    FeatureCatalogEntry {
        key: "gocardless_ibp",
        label: "Instant Bank Pay",
        description: "Open banking instant bank transfer via GoCardless",
        category: FeatureCategory::Payments,
        requires_config: true,
    },
    FeatureCatalogEntry {
        key: "gocardless",
        label: "Direct Debit",
        description: "UK Direct Debit via GoCardless (for subscriptions)",
        category: FeatureCategory::Payments,
        requires_config: true,
    },
    FeatureCatalogEntry {
        key: "stripe_payments",
        label: "Credit / Debit Cards",
        description: "Card payments via Stripe (Visa, Mastercard, Amex)",
        category: FeatureCategory::Payments,
        requires_config: true,
    },
    FeatureCatalogEntry {
        key: "wallid_payments",
        label: "Pay by Bank (Wallid)",
        description: "Open banking instant bank transfer via Wallid",
        category: FeatureCategory::Payments,
        requires_config: true,
    },
    FeatureCatalogEntry {
        key: "paypal_payments",
        label: "PayPal",
        description: "PayPal wallet payments",
        category: FeatureCategory::Payments,
        requires_config: true,
    },
    FeatureCatalogEntry {
        key: "fena",
        label: "Pay by Bank (FENA)",
        description: "Open banking via FENA (deprecated; use Wallid)",
        category: FeatureCategory::Payments,
        requires_config: true,
    },
    FeatureCatalogEntry {
        key: "niftipay_payments",
        label: "Card (NiftiPay)",
        description: "Card-to-crypto checkout via NiftiPay hosted page",
        category: FeatureCategory::Payments,
        requires_config: true,
    },
    // ── Marketing ─────────────────────────────────────────────────
    FeatureCatalogEntry {
        key: "loyalty_program",
        label: "Loyalty Program",
        description: "Earn points on purchases, redeem for discounts",
        category: FeatureCategory::Marketing,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "abandoned_cart",
        label: "Abandoned Cart Recovery",
        description: "Automated recovery emails for incomplete checkouts",
        category: FeatureCategory::Marketing,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "reorder_reminders",
        label: "Reorder Reminders",
        description: "Predictive reorder emails based on purchase cycle",
        category: FeatureCategory::Marketing,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "capi_tracking",
        label: "CAPI Conversion Tracking",
        description: "Server-side events to Meta, TikTok, Google",
        category: FeatureCategory::Marketing,
        requires_config: true,
    },
    // ── Operations ────────────────────────────────────────────────
    FeatureCatalogEntry {
        key: "fraud_detection",
        label: "Fraud Detection",
        description: "Automated order scoring with admin review queue",
        category: FeatureCategory::Operations,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "dynamic_pricing",
        label: "Dynamic Pricing",
        description: "Stock-based price adjustments (low-stock premium, clearance)",
        category: FeatureCategory::Operations,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "regulatory_scanner",
        label: "Regulatory Scanner",
        description: "Daily ECHA compliance check for product CAS numbers",
        category: FeatureCategory::Operations,
        requires_config: true,
    },
    FeatureCatalogEntry {
        key: "gdpr_tools",
        label: "GDPR Tools",
        description: "Self-service data export and account erasure",
        category: FeatureCategory::Operations,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "service_ops",
        label: "Trade Services",
        description: "Quotes, jobs, crew scheduling and customer self-booking",
        category: FeatureCategory::Operations,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "research_use_consent",
        label: "Research-Use Consent",
        description: "Require 18+ / research-use-only / terms consent on \
                      every order (research-chemicals legal posture; off \
                      for ordinary commerce)",
        category: FeatureCategory::Operations,
        requires_config: false,
    },
    // ── UX & Presentation ────────────────────────────────────────
    FeatureCatalogEntry {
        key: "testimonials",
        label: "Customer Testimonials",
        description: "Testimonial cards on homepage and product pages",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "hero_imagery",
        label: "Hero Imagery",
        description: "Cinematic hero section on homepage",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "product_faqs",
        label: "Product FAQs",
        description: "Expandable FAQ section on product pages",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "faceted_filters",
        label: "Faceted Filters",
        description: "Price, mass, and sort filters on product listing",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "sticky_mobile_cart",
        label: "Mobile Sticky Cart",
        description: "Persistent add-to-cart bar on mobile product pages",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "quality_page",
        label: "Quality Assurance Page",
        description: "Dedicated /quality page explaining HPLC testing",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "social_proof",
        label: "Social Proof Counters",
        description: "Order count and activity indicators on product pages",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "press_bar",
        label: "Press / Media Bar",
        description: "As-featured-in logo bar on homepage",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "image_cdn",
        label: "Image CDN (AVIF/WebP)",
        description: "Responsive image conversion with modern formats",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "express_checkout",
        label: "Express Checkout (Apple/Google Pay)",
        description: "One-tap checkout via Stripe Payment Links",
        category: FeatureCategory::Payments,
        requires_config: true,
    },
    FeatureCatalogEntry {
        key: "checkout_single_page",
        label: "Single-Page Checkout",
        description: "One-page delivery, payment and pay layout (rollout kill switch)",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "solubility_data",
        label: "Solubility Data",
        description: "Display solubility information on product pages",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "sds_download",
        label: "SDS Downloads",
        description: "Safety Data Sheet download links on product pages",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "pubchem_links",
        label: "PubChem Cross-References",
        description: "Link to PubChem compound database entries",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
    FeatureCatalogEntry {
        key: "product_videos",
        label: "Product Videos",
        description: "Video player on product pages (MP4 or YouTube)",
        category: FeatureCategory::Commerce,
        requires_config: false,
    },
];

// ═══════════════════════════════════════════════════════════════
// LOCALIZATION
// ═══════════════════════════════════════════════════════════════

/// Internationalisation settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalizationConfig {
    /// Enabled locale codes (subset of the 11 supported: en, sv, de, fr, es,
    /// it, nl, da, no, fi, pl).
    #[serde(default = "default_locales")]
    pub enabled_locales: Vec<String>,

    /// Subset of `enabled_locales` whose email translations have been
    /// reviewed by native speakers per §14 of `docs/TRANSLATION_REVIEW.md`.
    /// Locales outside this set are demoted to `default_locale` at email
    /// render time so LLM-drafted translations cannot reach customers
    /// before sign-off. Updated by ops after each translator review cycle.
    #[serde(default = "default_email_enabled_locales")]
    pub email_enabled_locales: Vec<String>,

    /// Default locale for the root URL.
    #[serde(default = "default_locale")]
    pub default_locale: String,

    /// Whether locale-prefixed URLs are used (e.g., `/de/products`).
    #[serde(default = "default_true")]
    pub locale_prefixed_urls: bool,
}

impl Default for LocalizationConfig {
    fn default() -> Self {
        Self {
            enabled_locales: default_locales(),
            email_enabled_locales: default_email_enabled_locales(),
            default_locale: default_locale(),
            locale_prefixed_urls: true,
        }
    }
}

fn default_locales() -> Vec<String> {
    vec![
        "en".to_string(),
        "sv".to_string(),
        "de".to_string(),
        "fr".to_string(),
        "es".to_string(),
        "it".to_string(),
        "nl".to_string(),
        "da".to_string(),
        "no".to_string(),
        "fi".to_string(),
        "pl".to_string(),
    ]
}

/// Subset of `default_locales()` with all 30 M6 keys translated and
/// reviewed. The remaining 7 locales (`es`, `it`, `nl`, `da`, `no`, `fi`,
/// `pl`) carry LLM-drafted translations in `messages.json` that must not
/// reach customers until native-speaker review per §14.
fn default_email_enabled_locales() -> Vec<String> {
    vec![
        "en".to_string(),
        "de".to_string(),
        "fr".to_string(),
        "sv".to_string(),
    ]
}

fn default_locale() -> String {
    "en".to_string()
}

// ═══════════════════════════════════════════════════════════════
// CURRENCY
// ═══════════════════════════════════════════════════════════════

/// Currency display configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurrencyConfig {
    /// ISO 4217 currency code for display and default pricing.
    #[serde(default = "default_currency")]
    pub default: String,

    /// Currency symbol position: `"before"` or `"after"` the amount.
    #[serde(default = "default_symbol_position")]
    pub symbol_position: String,

    /// Number of decimal places to display.
    #[serde(default = "default_decimals")]
    pub decimals: u32,

    /// Thousands separator.
    #[serde(default = "default_thousands_sep")]
    pub thousands_separator: String,

    /// Decimal separator.
    #[serde(default = "default_decimal_sep")]
    pub decimal_separator: String,
}

impl Default for CurrencyConfig {
    fn default() -> Self {
        Self {
            default: default_currency(),
            symbol_position: default_symbol_position(),
            decimals: default_decimals(),
            thousands_separator: default_thousands_sep(),
            decimal_separator: default_decimal_sep(),
        }
    }
}

fn default_currency() -> String {
    "GBP".to_string()
}

fn default_symbol_position() -> String {
    "before".to_string()
}

const fn default_decimals() -> u32 {
    2
}

fn default_thousands_sep() -> String {
    ",".to_string()
}

fn default_decimal_sep() -> String {
    ".".to_string()
}

// ═══════════════════════════════════════════════════════════════
// PAYMENTS
// ═══════════════════════════════════════════════════════════════

/// Payment method configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaymentConfig {
    /// Cryptocurrency coins accepted by this brand.
    #[serde(default = "default_crypto_coins")]
    pub crypto_coins: Vec<String>,

    /// Ethereum ERC-20 contract addresses per network.
    #[serde(default)]
    pub erc20_contracts: std::collections::HashMap<String, String>,

    /// Solana RPC URL (or empty for default public RPC).
    #[serde(default)]
    pub solana_rpc_url: String,

    /// Etherscan API key for Ethereum payment verification.
    #[serde(default)]
    pub etherscan_api_key: String,

    /// Multi-chain crypto network registry (`payments.crypto_networks`).
    #[serde(default)]
    pub crypto_networks: std::collections::HashMap<String, CryptoNetworkConfig>,

    /// `GoCardless` creditor scheme (e.g., `"sepa_core"`, `"bacs"`).
    #[serde(default)]
    pub gocardless_scheme: String,

    /// Default payment provider selected at checkout (e.g., `"fena"`, `"crypto"`).
    #[serde(default = "default_payment_provider")]
    pub default_provider: String,

    /// Per-provider configuration keyed by provider name.
    #[serde(default)]
    pub providers: std::collections::HashMap<String, PaymentProviderEntry>,
}

/// Configuration for a single payment provider as shown in the checkout UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct PaymentProviderEntry {
    /// Display label for the tab (e.g., "Bank Transfer").
    #[serde(default)]
    pub label: String,
    /// Whether this provider is enabled for this brand.
    #[serde(default)]
    pub enabled: bool,
    /// Whether to show a "Recommended" badge on this tab.
    #[serde(default)]
    pub recommended: bool,
    /// Display order (lower = first tab).
    #[serde(default = "default_tab_order")]
    pub tab_order: i32,
    /// Whether this provider is only for subscription setup (not one-off checkout).
    #[serde(default)]
    pub subscription_only: bool,
    /// Whether additional configuration (API keys) is required before enabling.
    #[serde(default)]
    pub requires_config: bool,
    /// Countries whose own bank rail this is: offered *only* there, and promoted
    /// to the recommended rail. Empty = this is not a local rail.
    #[serde(default)]
    pub local_countries: Vec<String>,
    /// Countries where this rail is offered. Empty = no country limit.
    #[serde(default)]
    pub countries: Vec<String>,
    /// Countries where this rail is never offered.
    #[serde(default)]
    pub excluded_countries: Vec<String>,
    /// Checkout currencies that override [`Self::yields_to_local`].
    #[serde(default)]
    pub currencies: Vec<String>,
    /// Hide this rail where another rail is the country's local one. Opt-in: a
    /// declared `true` is honoured even when the compiled floor is silent.
    #[serde(default)]
    pub yields_to_local: bool,
    /// Whether this rail may be the recommended one. `None` = not declared, so
    /// the compiled floor decides (the storefront reads an absent field the
    /// same way).
    #[serde(default)]
    pub recommendable: Option<bool>,
}

impl Default for PaymentProviderEntry {
    fn default() -> Self {
        Self {
            label: String::new(),
            enabled: false,
            recommended: false,
            tab_order: default_tab_order(),
            subscription_only: false,
            requires_config: false,
            local_countries: Vec::new(),
            countries: Vec::new(),
            excluded_countries: Vec::new(),
            currencies: Vec::new(),
            yields_to_local: false,
            recommendable: None,
        }
    }
}

/// One rail's effective eligibility: the `brand.toml` declaration merged field
/// by field over the compiled floor ([`compiled_rail_rule`]).
///
/// This is the Rust twin of the `RAIL_RULES` table in
/// `apps/web/src/lib/payment-rail.ts`, and the two are pinned to each other by
/// `apps/web/tests/fixtures/payment-rail-rules.json`. The engine both *serves*
/// the resolved rules (so the storefront evaluates what the API enforces) and
/// *enforces* them (`validate_order_request`), which is what stops checkout and
/// order creation from disagreeing about a rail.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RailRule {
    /// Countries whose own bank rail this is: offered *only* there, and promoted.
    pub local_countries: Vec<String>,
    /// Countries where this rail is offered (empty = no country limit).
    pub countries: Vec<String>,
    /// Countries where this rail is never offered.
    pub excluded_countries: Vec<String>,
    /// Checkout currencies that override `yields_to_local`.
    pub currencies: Vec<String>,
    /// Hide this rail where another rail is the country's local one.
    pub yields_to_local: bool,
    /// Whether this rail may be the recommended one.
    pub recommendable: bool,
    /// Display order (lower = first row). Never decides eligibility, but the
    /// served value has to match the storefront's mirror or the rows reorder.
    pub tab_order: i32,
}

/// The compiled floor for one rail, used for every field a brand does not
/// declare.
#[derive(Debug, Clone, Copy)]
pub struct CompiledRailRule {
    /// See [`RailRule::local_countries`].
    pub local_countries: &'static [&'static str],
    /// See [`RailRule::countries`].
    pub countries: &'static [&'static str],
    /// See [`RailRule::excluded_countries`].
    pub excluded_countries: &'static [&'static str],
    /// See [`RailRule::currencies`].
    pub currencies: &'static [&'static str],
    /// See [`RailRule::yields_to_local`].
    pub yields_to_local: bool,
    /// See [`RailRule::recommendable`]; `None` = the default, `true`.
    pub recommendable: Option<bool>,
    /// See [`RailRule::tab_order`].
    pub tab_order: i32,
}

/// The engine's compiled rail matrix — the floor a brand cannot silently widen.
///
/// A brand may always *narrow* a rail by declaring its own fields in
/// `brand.toml`, and may widen one only by declaring the widening: an empty
/// declaration means "not declared", never "no limit". That keeps a relaxed
/// rail a visible, reviewed config change instead of an omission.
///
/// `None` means this build knows nothing about the key, which leaves it ungated.
#[must_use]
pub fn compiled_rail_rule(key: &str) -> Option<CompiledRailRule> {
    /// No country or currency limits.
    const EMPTY: &[&str] = &[];
    let rule = match key {
        // Fena is the UK Open Banking rail.
        "fena" => CompiledRailRule {
            local_countries: &["GB"],
            countries: EMPTY,
            excluded_countries: EMPTY,
            currencies: EMPTY,
            yields_to_local: false,
            recommendable: None,
            tab_order: 1,
        },
        // Wallid is the European (EUR) bank rail.
        "wallid" => CompiledRailRule {
            local_countries: &["BE", "FR", "IE", "NL", "PT", "ES"],
            countries: EMPTY,
            excluded_countries: EMPTY,
            currencies: EMPTY,
            yields_to_local: false,
            recommendable: None,
            // Ties with fena on purpose: the Pay by Bank group has to anchor
            // first, and fena/wallid are never offered in the same country.
            tab_order: 1,
        },
        // The global instant-payment link: every country except the US, whose
        // own fiat rail is the wire.
        "revolut" => CompiledRailRule {
            local_countries: EMPTY,
            countries: EMPTY,
            excluded_countries: &["US"],
            currencies: EMPTY,
            yields_to_local: false,
            recommendable: None,
            tab_order: 2,
        },
        // The rail for the US and for every country without a local bank rail.
        // It steps aside for fena/wallid, which settle GBP/EUR only — hence the
        // USD override — and is never offered in the restricted Nordics+Poland.
        "wire_transfer" => CompiledRailRule {
            local_countries: EMPTY,
            countries: EMPTY,
            excluded_countries: &["SE", "DK", "NO", "PL", "FI"],
            currencies: &["USD"],
            yields_to_local: true,
            recommendable: None,
            tab_order: 3,
        },
        // Always offered, never promoted to the recommended rail.
        "crypto" => CompiledRailRule {
            local_countries: EMPTY,
            countries: EMPTY,
            excluded_countries: EMPTY,
            currencies: EMPTY,
            yields_to_local: false,
            recommendable: Some(false),
            tab_order: 4,
        },
        // NiftiPay card-to-crypto, offered in Czechia only; not a local bank rail.
        "niftipay" => CompiledRailRule {
            local_countries: EMPTY,
            countries: &["CZ"],
            excluded_countries: EMPTY,
            currencies: EMPTY,
            yields_to_local: false,
            recommendable: None,
            tab_order: 5,
        },
        _ => return None,
    };
    Some(rule)
}

/// Declared countries win when non-empty; empty falls back to the compiled
/// floor. Upper-cased, so a lower-case declaration still matches an ISO code.
fn resolve_countries(declared: &[String], floor: Option<&'static [&'static str]>) -> Vec<String> {
    if declared.is_empty() {
        floor.map_or_else(Vec::new, |codes| {
            codes.iter().map(|code| (*code).to_string()).collect()
        })
    } else {
        declared.iter().map(|code| code.to_uppercase()).collect()
    }
}

/// A declared `tab_order` wins; the shared default means "not declared", so the
/// compiled floor decides instead of the row falling to the end of the list.
const fn resolve_tab_order(declared: i32, floor: Option<i32>) -> i32 {
    if declared == default_tab_order() {
        match floor {
            Some(order) => order,
            None => default_tab_order(),
        }
    } else {
        declared
    }
}

impl PaymentProviderEntry {
    /// This entry's effective rail rule: declared fields win, the compiled floor
    /// ([`compiled_rail_rule`]) fills the rest.
    #[must_use]
    pub fn rail_rule(&self, key: &str) -> RailRule {
        let floor = compiled_rail_rule(key);
        RailRule {
            local_countries: resolve_countries(
                &self.local_countries,
                floor.map(|rule| rule.local_countries),
            ),
            countries: resolve_countries(&self.countries, floor.map(|rule| rule.countries)),
            excluded_countries: resolve_countries(
                &self.excluded_countries,
                floor.map(|rule| rule.excluded_countries),
            ),
            currencies: resolve_countries(&self.currencies, floor.map(|rule| rule.currencies)),
            // An opt-in: a declared `true` wins, and a missing declaration is
            // never read as "false".
            yields_to_local: self.yields_to_local || floor.is_some_and(|rule| rule.yields_to_local),
            // An override, not an opt-in: only an explicit `false` narrows.
            recommendable: self
                .recommendable
                .or_else(|| floor.and_then(|rule| rule.recommendable))
                .unwrap_or(true),
            tab_order: resolve_tab_order(self.tab_order, floor.map(|rule| rule.tab_order)),
        }
    }
}

impl RailRule {
    /// Is this rail offered for delivery to `country` at `currency`?
    ///
    /// Mirrors `railVisible()` in `apps/web/src/lib/payment-rail.ts`, with one
    /// deliberate difference: `currency` is `None` when the caller does not know
    /// the checkout currency, and the `yields_to_local` clause then does not
    /// apply. The storefront always knows the currency; order creation usually
    /// does not — the request only carries `chosen_display_currency` for Wallid
    /// orders (the engine's FX lock is Wallid-only) — and hiding a yielding rail
    /// there would reject *every* wire order, not just the ones in a currency its
    /// local rail cannot settle.
    #[must_use]
    pub fn is_visible(
        &self,
        key: &str,
        country: &str,
        currency: Option<&str>,
        siblings: &[(&str, Self)],
    ) -> bool {
        if self.excluded_countries.iter().any(|code| code == country) {
            return false;
        }
        if !self.countries.is_empty() && !self.countries.iter().any(|code| code == country) {
            return false;
        }
        // A local rail is offered exactly in the countries whose rail it is.
        if !self.local_countries.is_empty() {
            return self.local_countries.iter().any(|code| code == country);
        }
        // A yielding rail steps aside for the country's local rail — unless the
        // checkout currency is one the local rail cannot settle.
        if self.yields_to_local {
            let local = siblings
                .iter()
                .find(|(_, rule)| rule.local_countries.iter().any(|code| code == country));
            if let Some((local_key, _)) = local
                && *local_key != key
                && currency.is_some_and(|cur| !self.currencies.iter().any(|code| code == cur))
            {
                return false;
            }
        }
        true
    }
}

/// The rails a brand's one-off checkout can offer, with the compiled floor.
///
/// That is every provider the storefront can render (`enabled`, not
/// `subscription_only`). Both sides evaluate the matrix over exactly this set,
/// so "another rail is the local one here" means the same thing to the API and
/// to the checkout.
///
/// `enabled` / `subscription_only` are deliberately *not* gates on order
/// creation: they are checkout-display flags, and the subscription flows create
/// orders for rails that one-off checkout hides.
#[must_use]
pub fn checkout_rails(payments: &PaymentConfig) -> Vec<(&str, RailRule)> {
    payments
        .providers
        .iter()
        .filter(|(_, entry)| entry.enabled && !entry.subscription_only)
        .map(|(key, entry)| (key.as_str(), entry.rail_rule(key)))
        .collect()
}

/// The rails this brand offers for delivery to `country` at `currency`, in
/// display order (`tab_order`, then key) — the Rust twin of the storefront's
/// visible row list.
#[must_use]
pub fn visible_rails<'a>(
    payments: &'a PaymentConfig,
    country: &str,
    currency: Option<&str>,
) -> Vec<&'a str> {
    let rails = checkout_rails(payments);
    let mut visible: Vec<(&str, i32)> = rails
        .iter()
        .filter(|(key, rule)| rule.is_visible(key, country, currency, &rails))
        .map(|(key, rule)| (*key, rule.tab_order))
        .collect();
    visible.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(b.0)));
    visible.into_iter().map(|(key, _)| key).collect()
}

/// Is `key` offered for delivery to `country` at `currency`?
///
/// The gate `validate_order_request` uses. A rail this brand does not declare at
/// all is not gated here — there is no rule to apply, which matches the
/// behaviour before the table existed.
#[must_use]
pub fn rail_offered(
    payments: &PaymentConfig,
    key: &str,
    country: &str,
    currency: Option<&str>,
) -> bool {
    let rails = checkout_rails(payments);
    rails
        .iter()
        .find(|(rail_key, _)| *rail_key == key)
        .is_none_or(|(_, rule)| rule.is_visible(key, country, currency, &rails))
}

fn default_payment_provider() -> String {
    "wallid".to_string()
}

const fn default_tab_order() -> i32 {
    99
}

impl Default for PaymentConfig {
    fn default() -> Self {
        Self {
            crypto_coins: default_crypto_coins(),
            erc20_contracts: std::collections::HashMap::new(),
            solana_rpc_url: String::new(),
            etherscan_api_key: String::new(),
            crypto_networks: std::collections::HashMap::new(),
            gocardless_scheme: String::new(),
            default_provider: default_payment_provider(),
            providers: default_providers(),
        }
    }
}

impl PaymentConfig {
    /// Extract the public-safe subset (no API keys).
    fn public(&self) -> PublicPaymentConfig {
        let providers: Vec<PublicPaymentProviderEntry> = self
            .providers
            .iter()
            .map(|(key, entry)| {
                // Serve the *resolved* rule, not the declaration alone: the
                // storefront merges a served field over its own compiled mirror
                // field by field, so an absent field would fall back to the
                // frontend's copy of the table instead of this one.
                let rule = entry.rail_rule(key);
                PublicPaymentProviderEntry {
                    key: key.clone(),
                    label: entry.label.clone(),
                    enabled: entry.enabled,
                    recommended: entry.recommended,
                    subscription_only: entry.subscription_only,
                    requires_config: entry.requires_config,
                    tab_order: rule.tab_order,
                    local_countries: rule.local_countries,
                    countries: rule.countries,
                    excluded_countries: rule.excluded_countries,
                    currencies: rule.currencies,
                    yields_to_local: rule.yields_to_local,
                    recommendable: rule.recommendable,
                }
            })
            .collect();

        PublicPaymentConfig {
            crypto_coins: self.crypto_coins.clone(),
            default_provider: self.default_provider.clone(),
            providers,
            crypto_networks: self.crypto_networks.clone(),
        }
    }
}

/// Public-facing payment config (served to frontend).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicPaymentConfig {
    /// Accepted cryptocurrency coin IDs.
    pub crypto_coins: Vec<String>,
    /// Default payment provider selected at checkout.
    pub default_provider: String,
    /// Payment providers with display configuration.
    pub providers: Vec<PublicPaymentProviderEntry>,
    /// Multi-chain crypto network registry (RPC endpoints, confirmation
    /// requirements) — served to the frontend for the network picker and
    /// consumed by the payment poller for on-chain verification.
    #[serde(default)]
    pub crypto_networks: std::collections::HashMap<String, CryptoNetworkConfig>,
}

/// One entry of `payments.crypto_networks` (brand.toml).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CryptoNetworkConfig {
    /// EIP-155 chain id (e.g. 1 = Ethereum, 8453 = Base).
    #[serde(default)]
    pub chain_id: u64,
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// `L1` / `L2` label.
    #[serde(default)]
    pub chain_type: String,
    /// `evm` / `tron` / `solana` family.
    #[serde(default)]
    pub chain_family: String,
    /// Primary public RPC endpoint — used by on-chain verification.
    #[serde(default)]
    pub rpc_url: String,
    /// Fallback RPCs, tried in order.
    #[serde(default)]
    pub fallback_rpc_urls: Vec<String>,
    /// Explorer human URL.
    #[serde(default)]
    pub explorer_url: String,
    /// Explorer API base (legacy V1 shape; the poller now prefers RPC).
    #[serde(default)]
    pub explorer_api_url: String,
    /// Native gas symbol (e.g. `ETH`).
    #[serde(default)]
    pub native_symbol: String,
    /// Average block time in seconds.
    #[serde(default)]
    pub block_time_seconds: f64,
    /// Confirmations required before a payment is marked paid.
    #[serde(default = "default_required_confirmations")]
    pub required_confirmations: i32,
    /// Whether customers may select this network. Missing = enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Default confirmations for a crypto network entry.
const fn default_required_confirmations() -> i32 {
    1
}

/// Public payment provider entry (served to frontend).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct PublicPaymentProviderEntry {
    /// Provider key (e.g., "fena", "crypto", "stripe").
    pub key: String,
    /// Display label for the tab.
    pub label: String,
    /// Whether this provider is enabled.
    pub enabled: bool,
    /// Whether to show a "Recommended" badge.
    pub recommended: bool,
    /// Display order (lower = first tab).
    pub tab_order: i32,
    /// Whether this provider is only for subscription setup.
    pub subscription_only: bool,
    /// Whether additional configuration (API keys) is required.
    pub requires_config: bool,
    /// Countries whose own bank rail this is: offered *only* there, and promoted.
    /// Always the resolved rule — see [`PaymentProviderEntry::rail_rule`].
    #[serde(default)]
    pub local_countries: Vec<String>,
    /// Countries where this provider is offered (empty = no country limit).
    #[serde(default)]
    pub countries: Vec<String>,
    /// Countries where this provider is never offered.
    #[serde(default)]
    pub excluded_countries: Vec<String>,
    /// Checkout currencies that override `yields_to_local`.
    #[serde(default)]
    pub currencies: Vec<String>,
    /// Whether this provider steps aside for the country's local rail.
    #[serde(default)]
    pub yields_to_local: bool,
    /// Whether this provider may be the recommended one.
    #[serde(default = "default_true")]
    pub recommendable: bool,
}

/// Default payment provider configuration (sensible defaults for KP-style brands).
fn default_providers() -> std::collections::HashMap<String, PaymentProviderEntry> {
    let mut m = std::collections::HashMap::new();
    m.insert(
        "fena".to_string(),
        PaymentProviderEntry {
            label: "Pay by Bank".to_string(),
            enabled: true,
            recommended: true,
            tab_order: 1,
            subscription_only: false,
            requires_config: false,
            ..PaymentProviderEntry::default()
        },
    );
    m.insert(
        "crypto".to_string(),
        PaymentProviderEntry {
            label: "Cryptocurrency".to_string(),
            enabled: true,
            recommended: false,
            tab_order: 2,
            subscription_only: false,
            requires_config: false,
            ..PaymentProviderEntry::default()
        },
    );
    m.insert(
        "gocardless".to_string(),
        PaymentProviderEntry {
            label: "Direct Debit".to_string(),
            enabled: true,
            recommended: false,
            tab_order: 3,
            subscription_only: true,
            requires_config: false,
            ..PaymentProviderEntry::default()
        },
    );
    m.insert(
        "gocardless_ibp".to_string(),
        PaymentProviderEntry {
            label: "Instant Bank Pay".to_string(),
            enabled: false,
            recommended: false,
            tab_order: 4,
            subscription_only: false,
            requires_config: false,
            ..PaymentProviderEntry::default()
        },
    );
    m.insert(
        "stripe".to_string(),
        PaymentProviderEntry {
            label: "Credit / Debit Card".to_string(),
            enabled: false,
            recommended: false,
            tab_order: 5,
            subscription_only: false,
            requires_config: true,
            ..PaymentProviderEntry::default()
        },
    );
    m.insert(
        "paypal".to_string(),
        PaymentProviderEntry {
            label: "PayPal".to_string(),
            enabled: false,
            recommended: false,
            tab_order: 6,
            subscription_only: false,
            requires_config: true,
            ..PaymentProviderEntry::default()
        },
    );
    m.insert(
        "bacs_dd".to_string(),
        PaymentProviderEntry {
            label: "Direct Debit".to_string(),
            enabled: false,
            recommended: false,
            tab_order: 7,
            subscription_only: true,
            requires_config: true,
            ..PaymentProviderEntry::default()
        },
    );
    m.insert(
        "wallid".to_string(),
        PaymentProviderEntry {
            label: "Bank Transfer".to_string(),
            enabled: true,
            recommended: true,
            tab_order: 1,
            subscription_only: false,
            requires_config: true,
            ..PaymentProviderEntry::default()
        },
    );
    m
}

fn default_crypto_coins() -> Vec<String> {
    vec![
        "btc".to_string(),
        "eth".to_string(),
        "usdt".to_string(),
        "usdc".to_string(),
        "lbtc".to_string(),
        "lusdt".to_string(),
    ]
}

// ═══════════════════════════════════════════════════════════════
// SHIPPING
// ═══════════════════════════════════════════════════════════════

/// A shipping zone with an explicit country list or catch-all.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZoneConfig {
    /// ISO 3166-1 alpha-2 country codes.
    /// `None` marks this zone as the catch-all/default.
    #[serde(default)]
    pub countries: Option<Vec<String>>,
    /// Flat shipping cost for this zone (major currency units).
    pub cost: f64,
}

/// Shipping zones and thresholds.
/// Trade-services booking policy (services vertical).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServiceConfig {
    /// Credential check types a resource must currently hold before
    /// customers can book it (e.g. `["dbs"]` for tutoring, `["gas_safe"]`
    /// for plumbing). Empty = no enforcement. See
    /// `ops_service::schema::resource_valid_checks`.
    #[serde(default)]
    pub required_checks: Vec<String>,
}

/// Zones are a named map. The zone with `countries: None` is the
/// catch-all fallback when no explicit country list matches.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShippingConfig {
    /// Orders at or above this amount ship free (in major currency units).
    #[serde(default = "default_free_threshold")]
    pub free_threshold: f64,
    /// ISO country codes this brand explicitly does NOT ship to.
    #[serde(default = "default_prohibited_countries")]
    pub prohibited_countries: Vec<String>,
    /// Named shipping zones. One should be a catch-all (`countries: None`).
    pub zones: HashMap<String, ZoneConfig>,
    /// Flat fee (major currency units) for the optional shipping-insurance
    /// opt-in. Charged once per order when the customer ticks the box.
    #[serde(default = "default_insurance_cost")]
    pub insurance_cost: f64,
    /// Delivery guarantee per zone: max business days before an insured
    /// order qualifies for refund/reship. Keyed by zone name matching
    /// [`Self::zones`]. The catch-all zone's value applies to any country
    /// whose zone is unlisted (defaults to 12).
    #[serde(default = "default_insurance_delivery_bd")]
    pub insurance_delivery_bd: HashMap<String, u32>,
}

impl ShippingConfig {
    /// Look up the flat shipping cost for a country.
    ///
    /// 1. Iterates zones with explicit country lists — first match wins.
    /// 2. Falls back to the catch-all zone (the one with `countries: None`).
    /// 3. If no catch-all exists, returns `Decimal::ZERO`.
    pub fn shipping_cost_for_country(&self, country: &str) -> Decimal {
        let upper = country.to_uppercase();
        for zone in self.zones.values() {
            if let Some(countries) = &zone.countries
                && countries.iter().any(|c| c.eq_ignore_ascii_case(&upper))
            {
                return Decimal::from_f64_retain(zone.cost).unwrap_or_default();
            }
        }
        for zone in self.zones.values() {
            if zone.countries.is_none() {
                return Decimal::from_f64_retain(zone.cost).unwrap_or_default();
            }
        }
        Decimal::ZERO
    }

    /// Look up the zone name (`uk`, `eu`, `world`, ...) for a country.
    ///
    /// 1. Iterates zones with explicit country lists — first match wins.
    /// 2. Falls back to the catch-all zone (the one with `countries: None`).
    /// 3. Returns `None` if no zone matches and no catch-all exists.
    pub fn zone_for_country(&self, country: &str) -> Option<&str> {
        let upper = country.to_uppercase();
        for (name, zone) in &self.zones {
            if let Some(countries) = &zone.countries
                && countries.iter().any(|c| c.eq_ignore_ascii_case(&upper))
            {
                return Some(name);
            }
        }
        self.zones
            .iter()
            .find(|(_, zone)| zone.countries.is_none())
            .map(|(name, _)| name.as_str())
    }

    /// Insurance delivery threshold (business days) for a country.
    ///
    /// Resolves the country's zone, then reads that zone's value from
    /// [`Self::insurance_delivery_bd`]. Unknown country or unlisted zone
    /// falls back to 14 (safe default: the `RoW` catch-all ships 6–7 BD,
    /// so 14 = 6–7 + 7 buffer).
    pub fn insurance_threshold_for_country(&self, country: &str) -> u32 {
        self.zone_for_country(country)
            .and_then(|zone| self.insurance_delivery_bd.get(zone).copied())
            .unwrap_or(14)
    }
}

impl Default for ShippingConfig {
    fn default() -> Self {
        let mut zones = HashMap::new();
        zones.insert(
            "uk".to_string(),
            ZoneConfig {
                countries: Some(vec!["GB".to_string()]),
                cost: 3.00,
            },
        );
        zones.insert(
            "world".to_string(),
            ZoneConfig {
                countries: None,
                cost: 10.00,
            },
        );
        Self {
            free_threshold: default_free_threshold(),
            prohibited_countries: default_prohibited_countries(),
            zones,
            insurance_cost: default_insurance_cost(),
            insurance_delivery_bd: default_insurance_delivery_bd(),
        }
    }
}

const fn default_free_threshold() -> f64 {
    50.0
}

fn default_prohibited_countries() -> Vec<String> {
    vec!["AU".to_string(), "NZ".to_string(), "JP".to_string()]
}

const fn default_insurance_cost() -> f64 {
    2.5
}

fn default_insurance_delivery_bd() -> HashMap<String, u32> {
    HashMap::from([("uk".into(), 10), ("eu".into(), 12), ("world".into(), 14)])
}

// ═══════════════════════════════════════════════════════════════
// CONTACT
// ═══════════════════════════════════════════════════════════════

/// Contact information displayed publicly.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ContactInfo {
    /// Public contact email.
    #[serde(default)]
    pub email: String,

    /// Public phone number (empty = not shown).
    #[serde(default)]
    pub phone: String,

    /// Physical address (for legal pages, invoices).
    #[serde(default)]
    pub address: AddressConfig,

    /// Social media profile URLs.
    #[serde(default)]
    pub social: SocialLinks,
}

/// Physical/mailing address.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AddressConfig {
    /// Street address line 1.
    #[serde(default)]
    pub line1: String,
    /// Street address line 2 (optional).
    #[serde(default)]
    pub line2: String,
    /// City / locality.
    #[serde(default)]
    pub city: String,
    /// Region / state / province.
    #[serde(default)]
    pub region: String,
    /// Postal / ZIP code.
    #[serde(default)]
    pub postal_code: String,
    /// ISO country code (e.g., `"GB"`).
    #[serde(default)]
    pub country: String,
}

/// Social media profile URLs.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SocialLinks {
    /// Twitter / X profile URL.
    #[serde(default)]
    pub twitter: String,
    /// Instagram profile URL.
    #[serde(default)]
    pub instagram: String,
    /// Facebook page URL.
    #[serde(default)]
    pub facebook: String,
    /// `LinkedIn` company URL.
    #[serde(default)]
    pub linkedin: String,
    /// `YouTube` channel URL.
    #[serde(default)]
    pub youtube: String,
    /// Telegram channel URL.
    #[serde(default)]
    pub telegram: String,
}

// ═══════════════════════════════════════════════════════════════
// LEGAL
// ═══════════════════════════════════════════════════════════════

/// Legal entity and regulatory information.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LegalConfig {
    /// Registered company number (e.g., Companies House number).
    #[serde(default)]
    pub company_number: String,

    /// VAT / tax registration number.
    #[serde(default)]
    pub vat_number: String,

    /// Regulatory disclaimer shown on all pages (e.g., "for research use only").
    #[serde(default)]
    pub disclaimer: String,

    /// Terms of service URL (relative path or absolute).
    #[serde(default = "default_terms_url")]
    pub terms_url: String,

    /// Privacy policy URL.
    #[serde(default = "default_privacy_url")]
    pub privacy_url: String,

    /// Cookie policy URL.
    #[serde(default = "default_cookies_url")]
    pub cookies_url: String,

    /// Refund policy URL.
    #[serde(default = "default_refund_url")]
    pub refund_url: String,
}

fn default_terms_url() -> String {
    "/terms".to_string()
}

fn default_privacy_url() -> String {
    "/privacy".to_string()
}

fn default_cookies_url() -> String {
    "/cookies".to_string()
}

fn default_refund_url() -> String {
    "/refund-policy".to_string()
}

// ═══════════════════════════════════════════════════════════════
// SEO
// ═══════════════════════════════════════════════════════════════

/// Search engine and social media optimisation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeoConfig {
    /// Default `<title>` content.
    #[serde(default)]
    pub title: String,

    /// Default meta description.
    #[serde(default)]
    pub description: String,

    /// Open Graph image URL (1200x630 recommended).
    #[serde(default = "default_og_image")]
    pub og_image: String,

    /// Twitter card type.
    #[serde(default = "default_twitter_card")]
    pub twitter_card: String,

    /// Structured data `@type` (e.g., `"Store"`, `"Organization"`).
    #[serde(default = "default_structured_type")]
    pub structured_data_type: String,
}

impl Default for SeoConfig {
    fn default() -> Self {
        Self {
            title: String::new(),
            description: String::new(),
            og_image: default_og_image(),
            twitter_card: default_twitter_card(),
            structured_data_type: default_structured_type(),
        }
    }
}

fn default_og_image() -> String {
    "/og-image.png".to_string()
}

fn default_twitter_card() -> String {
    "summary_large_image".to_string()
}

fn default_structured_type() -> String {
    "Store".to_string()
}

// ═══════════════════════════════════════════════════════════════
// NAVIGATION
// ═══════════════════════════════════════════════════════════════

/// Header and footer navigation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigationConfig {
    /// Header menu items.
    #[serde(default = "default_header_nav")]
    pub header: Vec<NavLink>,

    /// Footer menu items.
    #[serde(default = "default_footer_nav")]
    pub footer: Vec<NavLink>,
}

impl Default for NavigationConfig {
    fn default() -> Self {
        Self {
            header: default_header_nav(),
            footer: default_footer_nav(),
        }
    }
}

/// A navigation link.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavLink {
    /// Display label.
    pub label: String,
    /// URL path (relative or absolute).
    pub href: String,
}

fn default_header_nav() -> Vec<NavLink> {
    vec![
        NavLink {
            label: "Products".to_string(),
            href: "/products".to_string(),
        },
        NavLink {
            label: "About".to_string(),
            href: "/about".to_string(),
        },
        NavLink {
            label: "Blog".to_string(),
            href: "/blog".to_string(),
        },
        NavLink {
            label: "Contact".to_string(),
            href: "/contact".to_string(),
        },
    ]
}

fn default_footer_nav() -> Vec<NavLink> {
    vec![
        NavLink {
            label: "Terms".to_string(),
            href: "/terms".to_string(),
        },
        NavLink {
            label: "Privacy".to_string(),
            href: "/privacy".to_string(),
        },
        NavLink {
            label: "Cookies".to_string(),
            href: "/cookies".to_string(),
        },
    ]
}

// ═══════════════════════════════════════════════════════════════
// EMAIL BRANDING
// ═══════════════════════════════════════════════════════════════

/// Email template branding.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailBranding {
    /// From-address display name.
    #[serde(default = "default_email_from_name")]
    pub from_name: String,

    /// From-address email.
    #[serde(default = "default_email_from_address")]
    pub from_email: String,

    /// Accent colour for email template buttons/headers (hex string).
    #[serde(default = "default_email_accent")]
    pub accent_color: String,

    /// Absolute URL of the logo shown in the email header.
    /// Empty string omits the image and falls back to a text wordmark.
    #[serde(default)]
    pub logo_url: String,

    /// Footer text appended to transactional emails.
    #[serde(default)]
    pub footer_text: String,

    /// Optional post-order independent-verification links (an external
    /// lab-audit profile, the brand's Trustpilot page, a comparison
    /// listing) appended as a muted note in the order-confirmation
    /// email. Order-experience framing is the brand's responsibility;
    /// the engine renders whatever links are configured. Empty = the
    /// note doesn't render. Hrefs must be absolute.
    #[serde(default)]
    pub email_verifier_links: Vec<NavLink>,
}

impl Default for EmailBranding {
    fn default() -> Self {
        Self {
            from_name: default_email_from_name(),
            from_email: default_email_from_address(),
            accent_color: default_email_accent(),
            logo_url: String::new(),
            footer_text: String::new(),
            email_verifier_links: Vec::new(),
        }
    }
}

fn default_email_from_name() -> String {
    "No-Reply".to_string()
}

fn default_email_from_address() -> String {
    "noreply@example.com".to_string()
}

fn default_email_accent() -> String {
    "#2563eb".to_string()
}

// ═══════════════════════════════════════════════════════════════
// SERVER SECRETS (never serialised to frontend)
// ═══════════════════════════════════════════════════════════════

/// Server-only configuration containing secrets and internal endpoints.
///
/// This struct is explicitly excluded from [`BrandConfig::public`].
/// The `Debug` implementation redacts every credential so a stray
/// `tracing::debug!("{brand_config:?}")` cannot leak secrets into logs.
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct ServerSecrets {
    /// JWT signing secret.
    #[serde(default)]
    pub jwt_secret: String,

    /// Database connection URL.
    #[serde(default)]
    pub database_url: String,

    /// The estate's ACP merchant identity. Empty (the default) disables
    /// the allowance-gated checkout path entirely: `Allowance::check`
    /// refuses a wrong merchant, and an unconfigured merchant is the
    /// wrong merchant for every presented allowance.
    #[serde(default)]
    pub acp_merchant_id: String,

    /// Redis URL for caching and job queues.
    #[serde(default)]
    pub redis_url: String,

    /// Resend email API key.
    #[serde(default)]
    pub resend_api_key: String,

    /// HD wallet mnemonic for crypto payments.
    #[serde(default)]
    pub wallet_mnemonic: String,

    /// `GoCardless` access token.
    #[serde(default)]
    pub gocardless_token: String,

    /// `GoCardless` webhook secret.
    #[serde(default)]
    pub gocardless_webhook_secret: String,

    /// FENA webhook secret.
    #[serde(default)]
    pub fena_webhook_secret: String,

    /// Sentry DSN.
    #[serde(default)]
    pub sentry_dsn: String,

    /// `GoCardless` creditor ID.
    #[serde(default)]
    pub gocardless_creditor_id: String,

    /// Admin notification email (for contact form submissions).
    #[serde(default)]
    pub admin_email: String,

    /// Telegram bot token (from `@BotFather`).
    #[serde(default)]
    pub telegram_bot_token: String,

    /// Telegram chat ID (from @userinfobot).
    #[serde(default)]
    pub telegram_chat_id: String,

    /// Revolut merchant payment link (e.g. `<https://revolut.me/...>`).
    /// Set via brand.toml `[server] revolut_payment_link = "..."`.
    /// When empty, Revolut payment creation returns 500 (fail-closed).
    #[serde(default)]
    pub revolut_payment_link: String,
}

impl std::fmt::Debug for ServerSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerSecrets")
            .field("jwt_secret", &"<redacted>")
            .field("acp_merchant_id", &self.acp_merchant_id)
            .field("database_url", &"<redacted>")
            .field("redis_url", &"<redacted>")
            .field("resend_api_key", &"<redacted>")
            .field("wallet_mnemonic", &"<redacted>")
            .field("gocardless_token", &"<redacted>")
            .field("gocardless_webhook_secret", &"<redacted>")
            .field("fena_webhook_secret", &"<redacted>")
            .field("sentry_dsn", &"<redacted>")
            .field("gocardless_creditor_id", &"<redacted>")
            .field("admin_email", &self.admin_email)
            .field("telegram_bot_token", &"<redacted>")
            .field("telegram_chat_id", &"<redacted>")
            .field("revolut_payment_link", &"<redacted>")
            .finish()
    }
}

// ═══════════════════════════════════════════════════════════════
// PUBLIC BRAND CONFIG (frontend-safe subset)
// ═══════════════════════════════════════════════════════════════

/// The frontend-safe subset of [`BrandConfig`], served by
/// `GET /api/v1/tenant/config`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicBrandConfig {
    /// Schema version for forward-compatible parsing.
    pub schema_version: u32,
    /// Brand identity, theme, logos.
    pub brand: BrandIdentity,
    /// Theme tokens (palettes, fonts, radius) for storefront theming.
    pub theme: ThemeConfig,
    /// Feature flags.
    pub features: FeatureFlags,
    /// Locale and i18n settings.
    pub localization: LocalizationConfig,
    /// Currency display configuration.
    pub currency: CurrencyConfig,
    /// Public payment method info (no API keys).
    pub payments: PublicPaymentConfig,
    /// Shipping zones and costs.
    pub shipping: ShippingConfig,
    /// Contact information.
    pub contact: ContactInfo,
    /// Legal entity and regulatory text.
    pub legal: LegalConfig,
    /// SEO and social metadata.
    pub seo: SeoConfig,
    /// Header and footer navigation.
    pub navigation: NavigationConfig,
    /// Email branding.
    pub email: EmailBranding,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_config_has_name_and_domain() {
        let config = BrandConfig::minimal("Test Brand", "test.com");
        assert_eq!(config.brand.name, "Test Brand");
        assert_eq!(config.brand.domain, "test.com");
        assert_eq!(config.schema_version, CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn public_config_excludes_secrets() {
        let config = BrandConfig::minimal("Test", "test.com");
        let public = config.public();
        // PublicBrandConfig should not have a `server` field at all
        let json = serde_json::to_string(&public).unwrap();
        assert!(!json.contains("jwt_secret"));
        assert!(!json.contains("database_url"));
        assert!(!json.contains("wallet_mnemonic"));
        assert!(!json.contains("resend_api_key"));
    }

    #[test]
    fn default_config_has_all_locales() {
        let config = BrandConfig::default();
        assert_eq!(config.localization.enabled_locales.len(), 11);
        assert_eq!(config.localization.default_locale, "en");
    }

    /// Production gate: the default `email_enabled_locales` is exactly the
    /// M6-proven set (`en`, `de`, `fr`, `sv`). Every locale in this list
    /// must have all 30 M6 keys translated per §14 of
    /// `docs/TRANSLATION_REVIEW.md`. Ops should add a locale here only
    /// after native-speaker review sign-off — never flip the entire
    /// `enabled_locales` to keep the gate tight.
    #[test]
    fn default_email_enabled_locales_is_m6_sentinel() {
        let config = BrandConfig::default();
        assert_eq!(
            config.localization.email_enabled_locales,
            vec!["en", "de", "fr", "sv"],
        );
        assert!(
            config
                .localization
                .email_enabled_locales
                .iter()
                .all(|l| config.localization.enabled_locales.contains(l)),
            "every email-enabled locale must also be in enabled_locales",
        );
    }

    #[test]
    fn default_features_are_enabled() {
        let config = BrandConfig::default();
        assert!(config.features.customer_accounts);
        assert!(config.features.blog);
        assert!(config.features.reviews);
        assert!(!config.features.gocardless);
        assert!(!config.features.fena);
    }

    #[test]
    fn theme_defaults_are_valid_hex() {
        let theme = ThemeConfig::default();
        assert!(theme.primary_palette.c500.starts_with('#'));
        assert!(theme.surface_palette.c900.starts_with('#'));
    }

    #[test]
    fn config_roundtrips_through_json() {
        let config = BrandConfig::minimal("Roundtrip", "round.com");
        let json = serde_json::to_string(&config).unwrap();
        let parsed: BrandConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.brand.name, "Roundtrip");
        assert_eq!(parsed.brand.domain, "round.com");
    }

    #[test]
    fn shipping_defaults_match_kp_values() {
        let shipping = ShippingConfig::default();
        assert!((shipping.free_threshold - 50.0).abs() < f64::EPSILON);
        assert!((shipping.zones["uk"].cost - 3.00).abs() < 0.001);
        assert!((shipping.zones["world"].cost - 10.00).abs() < 0.001);
        assert!((shipping.zones["world"].countries.is_none()));
        assert!(shipping.prohibited_countries.contains(&"AU".to_string()));
    }

    #[test]
    fn insurance_defaults_match_zone_guarantees() {
        let shipping = ShippingConfig::default();
        assert!((shipping.insurance_cost - 2.5).abs() < f64::EPSILON);
        assert_eq!(shipping.insurance_delivery_bd["uk"], 10);
        assert_eq!(shipping.insurance_delivery_bd["eu"], 12);
        assert_eq!(shipping.insurance_delivery_bd["world"], 14);
    }

    #[test]
    fn insurance_threshold_resolves_per_zone() {
        let shipping = ShippingConfig::default();
        assert_eq!(shipping.insurance_threshold_for_country("GB"), 10);
        assert_eq!(shipping.insurance_threshold_for_country("gb"), 10);
        assert_eq!(shipping.insurance_threshold_for_country("DE"), 14);
        assert_eq!(shipping.insurance_threshold_for_country("US"), 14);
        assert_eq!(shipping.insurance_threshold_for_country("XX"), 14);
    }

    #[test]
    fn zone_for_country_finds_explicit_then_catchall() {
        let shipping = ShippingConfig::default();
        assert_eq!(shipping.zone_for_country("GB"), Some("uk"));
        assert_eq!(shipping.zone_for_country("US"), Some("world"));
        assert_eq!(shipping.zone_for_country("XX"), Some("world"));
    }

    #[test]
    fn crypto_coins_default_includes_btc_eth() {
        let payments = PaymentConfig::default();
        assert!(payments.crypto_coins.contains(&"btc".to_string()));
        assert!(payments.crypto_coins.contains(&"eth".to_string()));
    }

    #[test]
    fn navigation_defaults_have_products_link() {
        let nav = NavigationConfig::default();
        assert!(nav.header.iter().any(|l| l.href == "/products"));
        assert!(nav.footer.iter().any(|l| l.href == "/terms"));
    }

    // ── Rail eligibility (payments.providers) ───────────────────────────
    //
    // The matrix these tests pin is the one the storefront evaluates
    // (`apps/web/src/lib/payment-rail.ts`); `brand.toml` is the single
    // declaration site both sides read, and
    // `apps/web/tests/fixtures/payment-rail-rules.json` is the shared fixture.

    /// The rails `brand.toml` declares, each declaring no eligibility field of
    /// its own — so the compiled floor has to produce the whole matrix, which is
    /// what makes `brand.toml` a mirror of the engine rather than a second
    /// policy source.
    fn declared_providers() -> PaymentConfig {
        PaymentConfig {
            providers: [
                "fena",
                "wallid",
                "revolut",
                "wire_transfer",
                "crypto",
                "niftipay",
            ]
            .into_iter()
            .map(|key| {
                (
                    key.to_string(),
                    PaymentProviderEntry {
                        label: key.to_string(),
                        enabled: true,
                        ..PaymentProviderEntry::default()
                    },
                )
            })
            .collect(),
            ..PaymentConfig::default()
        }
    }

    #[test]
    fn compiled_floor_covers_every_declared_rail() {
        let payments = declared_providers();
        assert_eq!(
            visible_rails(&payments, "GB", Some("GBP")),
            vec!["fena", "revolut", "crypto"]
        );
        assert_eq!(
            visible_rails(&payments, "BE", Some("USD")),
            vec!["wallid", "revolut", "wire_transfer", "crypto"]
        );
        assert_eq!(
            visible_rails(&payments, "SE", Some("USD")),
            vec!["revolut", "crypto"]
        );
        assert_eq!(
            visible_rails(&payments, "CZ", Some("EUR")),
            vec!["revolut", "wire_transfer", "crypto", "niftipay"]
        );
        // A rail the floor knows nothing about is ungated, as before the table.
        assert!(rail_offered(&payments, "stripe", "US", None));
    }

    #[test]
    fn declared_fields_win_and_an_empty_declaration_is_not_a_limit() {
        let mut payments = declared_providers();
        let revolut = payments.providers.get_mut("revolut").expect("declared");
        // An explicit narrowing replaces the floor…
        revolut.excluded_countries = vec!["GB".to_string()];
        assert!(!rail_offered(&payments, "revolut", "GB", Some("GBP")));
        assert!(rail_offered(&payments, "revolut", "DE", Some("EUR")));
        // …and clearing it hands the field back to the floor rather than
        // widening the rail to every country.
        let revolut = payments.providers.get_mut("revolut").expect("declared");
        revolut.excluded_countries.clear();
        assert!(!rail_offered(&payments, "revolut", "US", Some("USD")));
        // A lower-case declaration still matches an ISO country code.
        let revolut = payments.providers.get_mut("revolut").expect("declared");
        revolut.excluded_countries = vec!["us".to_string()];
        assert!(!rail_offered(&payments, "revolut", "US", Some("USD")));
        assert!(rail_offered(&payments, "revolut", "GB", Some("GBP")));
    }

    #[test]
    fn rail_fields_default_independently() {
        let payments = declared_providers();
        // `recommendable` is an override, so an absent declaration has to stay
        // absent and let the floor's `false` through.
        let crypto = payments.providers.get("crypto").expect("declared");
        assert_eq!(crypto.recommendable, None);
        assert!(!crypto.rail_rule("crypto").recommendable);
        assert!(!crypto.rail_rule("crypto").yields_to_local);
        // …while a rail the floor leaves recommendable stays recommendable.
        let fena = payments.providers.get("fena").expect("declared");
        assert!(fena.rail_rule("fena").recommendable);
        // The wire's currency override only applies when the currency is known.
        // Order creation usually is not: the request carries
        // `chosen_display_currency` for Wallid orders only, so a wire order must
        // stay offered rather than be rejected for a currency it never sent.
        assert!(rail_offered(&payments, "wire_transfer", "GB", Some("USD")));
        assert!(!rail_offered(&payments, "wire_transfer", "GB", Some("GBP")));
        assert!(rail_offered(&payments, "wire_transfer", "GB", None));
    }

    #[test]
    fn public_payments_serve_resolved_rules_not_just_the_declaration() {
        let public = declared_providers().public();
        let fena = public
            .providers
            .iter()
            .find(|entry| entry.key == "fena")
            .expect("fena is served");
        assert_eq!(fena.local_countries, vec!["GB".to_string()]);
        assert!(fena.recommendable);
        // A served `true` here would overwrite the storefront's compiled `false`.
        let crypto = public
            .providers
            .iter()
            .find(|entry| entry.key == "crypto")
            .expect("crypto is served");
        assert!(!crypto.recommendable);
        let wire = public
            .providers
            .iter()
            .find(|entry| entry.key == "wire_transfer")
            .expect("wire_transfer is served");
        assert!(wire.yields_to_local);
        assert_eq!(wire.currencies, vec!["USD".to_string()]);
        assert_eq!(
            wire.excluded_countries,
            vec!["SE", "DK", "NO", "PL", "FI"]
                .into_iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<String>>()
        );
    }

    #[test]
    fn disabled_and_subscription_only_rails_leave_the_matrix() {
        // `enabled` / `subscription_only` are checkout-display flags, but they
        // still shape the matrix: a rail the storefront never renders must not
        // keep claiming to be a country's local bank rail, or it would hide the
        // wire for every customer of a brand that does not offer it.
        let mut payments = declared_providers();
        payments
            .providers
            .get_mut("wallid")
            .expect("declared")
            .enabled = false;
        assert_eq!(
            visible_rails(&payments, "BE", Some("GBP")),
            vec!["revolut", "wire_transfer", "crypto"]
        );
        // …while order creation still accepts it: neither flag is its gate, and
        // the subscription flows create orders for rails checkout hides.
        assert!(rail_offered(&payments, "wallid", "BE", Some("EUR")));

        // A subscription-only rail is likewise not a checkout rail at all.
        payments
            .providers
            .get_mut("crypto")
            .expect("declared")
            .subscription_only = true;
        assert!(!visible_rails(&payments, "SE", Some("GBP")).contains(&"crypto"));
    }
}

#[cfg(test)]
mod age_gate_tests {
    use super::*;

    /// MHRA remediation step 4: the `age_gate` flag exists, defaults off
    /// (backwards-compatible with brand.tomls that predate it), and
    /// round-trips through TOML.
    #[test]
    fn age_gate_defaults_off_and_roundtrips() {
        // Absent in JSON -> serde default (off). Present -> parsed.
        let flags: FeatureFlags = serde_json::from_str("{}").expect("parse");
        assert!(!flags.age_gate, "absent flag defaults off");

        let flags: FeatureFlags =
            serde_json::from_str("{\"age_gate\": true}").expect("parse");
        assert!(flags.age_gate, "present flag parses true");

        let out = serde_json::to_string(&flags).expect("serialize");
        assert!(out.contains("\"age_gate\":true"), "roundtrip keeps true");
    }

    /// The catalog entry must exist so the admin panel renders the
    /// toggle (a flag without catalog entry is admin-invisible).
    #[test]
    fn age_gate_is_in_the_catalog() {
        let entry = FEATURE_CATALOG
            .iter()
            .find(|e| e.key == "age_gate")
            .expect("age_gate catalog entry");
        assert_eq!(entry.label, "Age Verification Gate");
        assert!(!entry.requires_config);
        assert!(matches!(entry.category, FeatureCategory::Operations));
    }
}
