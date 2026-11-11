//! Centralized application configuration.
//!
//! All environment variables are read once at startup via `clap`'s `#[arg(env)]`
//! derive. This eliminates per-request `std::env::var` syscalls (notably the
//! `JWT_SECRET` hot-path bug) and validates required values before the server
//! starts accepting traffic.

use clap::Parser;

/// KP e-commerce API server configuration.
///
/// Values are read from environment variables (or a `.env` file via `clap`'s
/// built-in support). Required variables cause an immediate, descriptive error
/// at startup if missing.
///
/// **Security:** Custom `Debug` impl redacts all secrets — safe to log.
#[derive(Clone, Parser)]
#[command(name = "kp-api", about = "KP E-Commerce API Server")]
#[allow(clippy::struct_excessive_bools)]
pub struct Config {
    // ── Required ──────────────────────────────────────────────────────
    /// `PostgreSQL` connection string.
    #[arg(long, env = "DATABASE_URL")]
    pub database_url: String,

    /// HMAC secret for JWT signing and verification.
    #[arg(long, env = "JWT_SECRET")]
    pub jwt_secret: String,

    // ── Optional with defaults ────────────────────────────────────────
    /// Server listen port.
    #[arg(long, env = "PORT", default_value_t = 4000)]
    pub port: u16,

    /// Comma-separated list of allowed CORS origins.
    #[arg(long, env = "CORS_ORIGINS", default_value = "http://localhost:4321")]
    pub cors_origins: String,

    /// Sentry DSN for error tracking (empty or unset = disabled).
    #[arg(long, env = "SENTRY_DSN", default_value = "")]
    pub sentry_dsn: String,

    /// BIP39 mnemonic for HD wallet (unset = placeholder addresses).
    #[arg(long, env = "WALLET_MNEMONIC", default_value = "")]
    pub wallet_mnemonic: String,

    /// Redis URL for caching (unset = in-memory cache).
    #[arg(long, env = "REDIS_URL", default_value = "")]
    pub redis_url: String,

    /// ClickHouse HTTP base for the analytics plane (empty = disabled).
    #[arg(long, env = "CLICKHOUSE_URL", default_value = "")]
    pub clickhouse_url: String,

    /// ClickHouse database for the analytics plane.
    #[arg(long, env = "CLICKHOUSE_DATABASE", default_value = "analytics")]
    pub clickhouse_database: String,

    /// Admin email used as from-address and invoice brand email.
    #[arg(long, env = "ADMIN_EMAIL", default_value = "")]
    pub admin_email: String,

    /// Contact form notification recipient (falls back to `ADMIN_EMAIL` if empty).
    #[arg(long, env = "CONTACT_EMAIL", default_value = "")]
    pub contact_email: String,

    /// Base URL for links in emails.
    #[arg(long, env = "PUBLIC_BASE_URL", default_value = "http://localhost:4000")]
    pub public_base_url: String,

    /// Base64-encoded 32-byte key for customer referral email encryption.
    #[arg(long, env = "REFERRAL_ENCRYPTION_KEY", default_value = "")]
    pub referral_encryption_key: String,

    /// Percentage discount granted by customer referral codes.
    #[arg(long, env = "REFERRAL_DISCOUNT_PERCENT", default_value_t = 10)]
    pub referral_discount_percent: u8,
    /// Creator commission on referred-order subtotal (%). Extra refund
    /// quota credited to approved creators.
    #[arg(long, env = "CREATOR_COMMISSION_PERCENT", default_value_t = 10)]
    pub creator_commission_percent: u8,

    /// Tracing log filter.
    #[arg(long, env = "RUST_LOG", default_value = "info")]
    pub rust_log: String,

    /// Product image storage backend: `disk` (default, same layout as
    /// `/uploads` static serve) or `blobkit-memory` (tests).
    #[arg(long, env = "STORAGE_BACKEND", default_value = "disk")]
    pub storage_backend: String,

    // ── Database pool tuning ──────────────────────────────────────────
    /// Maximum number of database connections in the pool.
    #[arg(long, env = "DB_MAX_CONNECTIONS", default_value_t = 20)]
    pub db_max_connections: u32,

    /// Minimum number of idle connections maintained in the pool.
    #[arg(long, env = "DB_MIN_CONNECTIONS", default_value_t = 1)]
    pub db_min_connections: u32,

    /// Timeout in seconds when acquiring a connection from the pool.
    #[arg(long, env = "DB_ACQUIRE_TIMEOUT_SECS", default_value_t = 15)]
    pub db_acquire_timeout_secs: u64,

    /// Timeout in seconds before an idle connection is closed.
    #[arg(long, env = "DB_IDLE_TIMEOUT_SECS", default_value_t = 600)]
    pub db_idle_timeout_secs: u64,

    /// Dedicated database URL for the realtime bridge (`LISTEN`/`NOTIFY`).
    ///
    /// Postgres `LISTEN` requires a session-pinned connection, which
    /// transaction-mode poolers (Supabase Supavisor `:6543`) do not
    /// provide. When the main `DATABASE_URL` points at a transaction
    /// pooler, set this to a session-mode URL (`:5432`) so the bridge
    /// gets its own dedicated connection; defaults to `DATABASE_URL`.
    #[arg(long, env = "REALTIME_DATABASE_URL")]
    pub realtime_database_url: Option<String>,

    /// Maximum lifetime in seconds for any connection in the pool.
    #[arg(long, env = "DB_MAX_LIFETIME_SECS", default_value_t = 1800)]
    pub db_max_lifetime_secs: u64,

    /// Per-query statement timeout in milliseconds, applied on every
    /// pooled connection. Bounds how long one pathological query can
    /// hold its connection AND pool slot. `0` disables the guard.
    #[arg(long, env = "DB_STATEMENT_TIMEOUT_MS", default_value_t = 15_000)]
    pub db_statement_timeout_ms: u64,

    // ── Background workers ────────────────────────────────────────────
    /// Interval in hours for the data retention worker to run.
    #[arg(long, env = "DATA_RETENTION_INTERVAL_HOURS", default_value_t = 24)]
    pub data_retention_interval_hours: u64,

    /// Interval in hours for the batch expiry auto-transition worker. Default: 1.
    #[arg(long, env = "BATCH_EXPIRY_INTERVAL_HOURS", default_value_t = 1)]
    pub batch_expiry_interval_hours: u64,

    /// Interval in seconds for the subscription billing worker. Default: 300 (5 min).
    #[arg(long, env = "SUBSCRIPTION_WORKER_INTERVAL_SECS", default_value_t = 300)]
    pub subscription_worker_interval_secs: u64,

    /// Max subscriptions to bill per worker cycle.
    #[arg(long, env = "SUBSCRIPTION_WORKER_BATCH_SIZE", default_value_t = 50)]
    pub subscription_worker_batch_size: i64,

    /// Max dunning retries before subscription expires.
    #[arg(
        long,
        env = "SUBSCRIPTION_WORKER_MAX_DUNNING_RETRIES",
        default_value_t = 3
    )]
    pub subscription_worker_max_dunning_retries: i32,

    /// Fena checkout base URL.
    #[arg(
        long,
        env = "FENA_CHECKOUT_URL",
        default_value = "https://checkout.fena.co.uk"
    )]
    pub fena_checkout_url: String,

    /// Webhook secret for Fena payment webhook signature verification.
    #[arg(long, env = "FENA_WEBHOOK_SECRET", default_value = "")]
    pub fena_webhook_secret: String,

    /// Etherscan API key for ETH/ERC-20 payment verification (optional; improves rate limits).
    #[arg(long, env = "ETHERSCAN_API_KEY", default_value = "")]
    pub etherscan_api_key: String,

    /// `GoCardless` API access token for Direct Debit payments.
    #[arg(long, env = "GOCARDLESS_ACCESS_TOKEN", default_value = "")]
    pub gocardless_access_token: String,

    /// `GoCardless` webhook endpoint secret for signature verification.
    #[arg(long, env = "GOCARDLESS_WEBHOOK_SECRET", default_value = "")]
    pub gocardless_webhook_secret: String,

    /// `GoCardless` environment: `sandbox` or `live`.
    #[arg(long, env = "GOCARDLESS_ENVIRONMENT", default_value = "live")]
    pub gocardless_environment: String,

    /// `GoCardless` creditor ID (your organisation's GC creditor ID; empty = default creditor).
    #[arg(long, env = "GOCARDLESS_CREDITOR_ID", default_value = "")]
    pub gocardless_creditor_id: String,

    /// Stripe secret key for card payments (e.g., `sk_live_...` or `sk_test_...`).
    #[arg(long, env = "STRIPE_SECRET_KEY", default_value = "")]
    pub stripe_secret_key: String,

    /// Stripe webhook signing secret (e.g., `whsec_...`).
    #[arg(long, env = "STRIPE_WEBHOOK_SECRET", default_value = "")]
    pub stripe_webhook_secret: String,

    /// `PayPal` client ID for Smart Buttons.
    #[arg(long, env = "PAYPAL_CLIENT_ID", default_value = "")]
    pub paypal_client_id: String,

    /// `PayPal` client secret for server-side API calls.
    #[arg(long, env = "PAYPAL_CLIENT_SECRET", default_value = "")]
    pub paypal_client_secret: String,

    /// `PayPal` environment: `sandbox` or `live`.
    #[arg(long, env = "PAYPAL_ENVIRONMENT", default_value = "live")]
    pub paypal_environment: String,

    /// `OpenAI` API key for RAG support copilot embeddings.
    #[arg(long, env = "OPENAI_API_KEY", default_value = "")]
    pub openai_api_key: String,

    /// Fena integration ID (from Fena Business portal — formerly "terminal ID").
    #[arg(long, env = "FENA_API_KEY", default_value = "")]
    pub fena_api_key: String,

    /// Fena integration secret (terminal secret from Fena/FaizPay portal).
    #[arg(long, env = "FENA_API_SECRET", default_value = "")]
    pub fena_api_secret: String,

    /// Fena API base URL.
    #[arg(
        long,
        env = "FENA_API_BASE",
        default_value = "https://epos.api.prod-gcp.fena.co"
    )]
    pub fena_api_base: String,

    /// `NiftiPay` API key (Dashboard → Settings). Drives availability of
    /// the card-to-crypto checkout rail — empty disables the provider.
    #[arg(long, env = "NIFTIPAY_API_KEY", default_value = "")]
    pub niftipay_api_key: String,

    /// `NiftiPay` webhook secret (returned once when registering the
    /// webhook). Required to verify `x-signature` HMAC-SHA256 signatures.
    #[arg(long, env = "NIFTIPAY_WEBHOOK_SECRET", default_value = "")]
    pub niftipay_webhook_secret: String,

    /// `NiftiPay` API base URL.
    #[arg(
        long,
        env = "NIFTIPAY_API_BASE",
        default_value = "https://www.niftipay.com"
    )]
    pub niftipay_api_base: String,

    /// `NiftiPay` default on-ramp network for card-to-crypto checkout
    /// (`BTC` | `LTC` | `ETH` | `SOL` | `XRP`).
    #[arg(long, env = "NIFTIPAY_DEFAULT_NETWORK", default_value = "ETH")]
    pub niftipay_default_network: String,

    /// `NiftiPay` default on-ramp asset (`ETH`, `USDT`, `USDC`, …; ERC-20
    /// tokens require `network = ETH`).
    #[arg(long, env = "NIFTIPAY_DEFAULT_ASSET", default_value = "USDT")]
    pub niftipay_default_asset: String,

    /// Bacs DD provider API base URL (e.g., `SmartDebit`, London & Zurich).
    #[arg(long, env = "BACS_DD_API_BASE", default_value = "")]
    pub bacs_dd_api_base: String,

    /// Bacs DD provider API key.
    #[arg(long, env = "BACS_DD_API_KEY", default_value = "")]
    pub bacs_dd_api_key: String,

    /// Bacs DD provider webhook secret for HMAC verification.
    #[arg(long, env = "BACS_DD_WEBHOOK_SECRET", default_value = "")]
    pub bacs_dd_webhook_secret: String,

    /// Bacs DD provider display name (e.g., "`SmartDebit`", "London & Zurich").
    #[arg(long, env = "BACS_DD_PROVIDER_NAME", default_value = "Direct Debit")]
    pub bacs_dd_provider_name: String,

    /// `Wallid` API Key ID for open banking payments (Basic Auth username).
    #[arg(long, env = "WALLID_API_KEY", default_value = "")]
    pub wallid_api_key: String,

    /// `Wallid` API Key Secret (Basic Auth password). Paired with the Key ID.
    #[arg(long, env = "WALLID_API_SECRET", default_value = "")]
    pub wallid_api_secret: String,

    /// `Wallid` API base URL.
    #[arg(
        long,
        env = "WALLID_API_BASE",
        default_value = "https://payment-api.wallid.co/api/payment-gw/v1"
    )]
    pub wallid_api_base: String,

    /// `Wallid` webhook secret for HMAC signature verification (separate
    /// from the API Key Secret). Provided to Wallid when registering the
    /// webhook URL.
    #[arg(long, env = "WALLID_WEBHOOK_SECRET", default_value = "")]
    pub wallid_webhook_secret: String,

    /// Svix signing secret for Resend delivery webhooks (whsec_...).
    #[arg(long, env = "RESEND_WEBHOOK_SECRET", default_value = "")]
    pub resend_webhook_secret: String,

    /// Email marketing sync webhook URL (e.g., Resend Audiences import endpoint).
    #[arg(long, env = "EMAIL_MARKETING_WEBHOOK_URL", default_value = "")]
    pub email_marketing_webhook_url: String,

    /// Email marketing sync API key (bearer token for webhook).
    #[arg(long, env = "EMAIL_MARKETING_API_KEY", default_value = "")]
    pub email_marketing_api_key: String,

    /// Email marketing sync interval in seconds. Default: 86400 (24 hours).
    #[arg(long, env = "EMAIL_MARKETING_INTERVAL_SECS", default_value_t = 86400)]
    pub email_marketing_interval_secs: u64,

    /// Path to `brand.toml` for brand-specific configuration.
    /// If the file exists, it's parsed and overrides compiled defaults.
    /// Secrets (database URL, JWT, mnemonic) are always taken from env vars.
    #[arg(long, env = "BRAND_TOML_PATH", default_value = "brand.toml")]
    pub brand_toml_path: String,

    /// Interval in seconds for the abandoned cart worker. Default: 3600 (1 hour).
    #[arg(long, env = "ABANDONED_CART_INTERVAL_SECS", default_value_t = 3600)]
    pub abandoned_cart_interval_secs: u64,

    /// Hours before an unpaid order is considered abandoned. Default: 24.
    #[arg(long, env = "ABANDONED_CART_HOURS", default_value_t = 24)]
    pub abandoned_cart_hours: i64,

    /// Discount percent of the abandoned-cart recovery promo code. Default: 15.
    #[arg(long, env = "ABANDONED_CART_DISCOUNT_PCT", default_value_t = rust_decimal::Decimal::new(15, 0))]
    pub abandoned_cart_discount_pct: rust_decimal::Decimal,

    /// Validity (days) of the abandoned-cart recovery promo code. Default: 14.
    #[arg(long, env = "ABANDONED_CART_PROMO_VALID_DAYS", default_value_t = 14)]
    pub abandoned_cart_promo_valid_days: i64,

    /// Max reminders to send per abandoned-cart cycle. Default: 50.
    #[arg(long, env = "ABANDONED_CART_BATCH_SIZE", default_value_t = 50)]
    pub abandoned_cart_batch_size: i64,

    /// Enable the dev-only email-preview endpoint
    /// (`GET /api/v1/dev/email-previews`). Default: false. Renders every
    /// sendable template with hardcoded dummy data (no PII); intended for
    /// local dev / staging only — never enable in production.
    #[arg(long, env = "EMAIL_PREVIEWS_ENABLED", default_value_t = false)]
    pub email_previews_enabled: bool,

    // ── Server-Side Conversions API (CAPI) ────────────────────────
    /// Meta (Facebook) Pixel ID for server-side conversion tracking.
    #[arg(long, env = "META_PIXEL_ID", default_value = "")]
    pub meta_pixel_id: String,

    /// Meta (Facebook) Conversions API access token.
    #[arg(long, env = "META_ACCESS_TOKEN", default_value = "")]
    pub meta_access_token: String,

    /// `TikTok` Pixel ID for server-side conversion tracking.
    #[arg(long, env = "TIKTOK_PIXEL_ID", default_value = "")]
    pub tiktok_pixel_id: String,

    /// `TikTok` Events API access token.
    #[arg(long, env = "TIKTOK_ACCESS_TOKEN", default_value = "")]
    pub tiktok_access_token: String,

    /// Google Ads Conversion ID (format: AW-XXXXXXXXX).
    #[arg(long, env = "GOOGLE_ADS_CONV_ID", default_value = "")]
    pub google_ads_conv_id: String,

    /// Google Ads Conversion label.
    #[arg(long, env = "GOOGLE_ADS_CONV_LABEL", default_value = "")]
    pub google_ads_conv_label: String,

    // ── Reorder Reminders ─────────────────────────────────────────
    /// Interval in seconds for the reorder reminder worker. Default: 86400 (24h).
    #[arg(long, env = "REORDER_REMINDER_INTERVAL_SECS", default_value_t = 86400)]
    pub reorder_reminder_interval_secs: u64,

    /// Discount percent of the reorder-digest loyalty promo code. Default: 20.
    #[arg(long, env = "REORDER_REMINDER_DISCOUNT_PCT", default_value_t = rust_decimal::Decimal::new(20, 0))]
    pub reorder_reminder_discount_pct: rust_decimal::Decimal,

    /// Validity (days) of the reorder-digest loyalty promo window. Default: 30.
    #[arg(long, env = "REORDER_REMINDER_PROMO_VALID_DAYS", default_value_t = 30)]
    pub reorder_reminder_promo_valid_days: i64,

    // ── Regulatory Compliance Scanner ─────────────────────────────
    /// Enable the regulatory compliance scanner worker. Default: false.
    #[arg(long, env = "REGULATORY_SCAN_ENABLED", default_value_t = false)]
    pub regulatory_scan_enabled: bool,

    /// Interval in seconds for the regulatory scanner worker. Default: 86400 (24h).
    #[arg(long, env = "REGULATORY_SCAN_INTERVAL_SECS", default_value_t = 86_400)]
    pub regulatory_scan_interval_secs: u64,

    // ── B2B Purchase Orders ───────────────────────────────────────
    /// Enable B2B purchase order submission. Default: false.
    #[arg(long, env = "B2B_ENABLED", default_value_t = false)]
    pub b2b_enabled: bool,

    // ── Dynamic Pricing Engine ────────────────────────────────────
    /// Master switch for the dynamic pricing worker. Default: false.
    #[arg(long, env = "DYNAMIC_PRICING_ENABLED", default_value_t = false)]
    pub dynamic_pricing_enabled: bool,

    /// How often the dynamic pricing worker runs (seconds). Default: 3600 (1h).
    #[arg(long, env = "DYNAMIC_PRICING_INTERVAL_SECS", default_value_t = 3600)]
    pub dynamic_pricing_interval_secs: u64,

    /// Stock level below which a variant is considered LOW (scarcity). Default: 10.
    #[arg(
        long,
        env = "DYNAMIC_PRICING_LOW_STOCK_THRESHOLD",
        default_value_t = 10
    )]
    pub dynamic_pricing_low_stock_threshold: i32,

    /// Stock level above which a variant is considered EXCESS (clearance). Default: 200.
    #[arg(
        long,
        env = "DYNAMIC_PRICING_EXCESS_STOCK_THRESHOLD",
        default_value_t = 200
    )]
    pub dynamic_pricing_excess_stock_threshold: i32,

    /// Maximum price adjustment per cycle (percent). Default: 2.0.
    #[arg(
        long,
        env = "DYNAMIC_PRICING_MAX_ADJUSTMENT_PCT",
        default_value_t = 2.0
    )]
    pub dynamic_pricing_max_adjustment_pct: f64,

    /// Scarcity premium applied to low-stock variants (percent). Default: 10.0.
    #[arg(
        long,
        env = "DYNAMIC_PRICING_SCARCITY_PREMIUM_PCT",
        default_value_t = 10.0
    )]
    pub dynamic_pricing_scarcity_premium_pct: f64,

    /// Clearance discount applied to excess-stock variants (percent). Default: 5.0.
    #[arg(
        long,
        env = "DYNAMIC_PRICING_CLEARANCE_DISCOUNT_PCT",
        default_value_t = 5.0
    )]
    pub dynamic_pricing_clearance_discount_pct: f64,

    // ── Invoice / Tax (VAT) configuration ────────────────────────────
    /// Tax rate applied to invoices, e.g. `0.20` for 20% UK VAT. Default: 0 (no tax).
    #[arg(long, env = "TAX_RATE", default_value_t = 0.0)]
    pub tax_rate: f64,

    /// Display name for the tax regime on invoices (`VAT`, `Sales Tax`, `MwSt`).
    #[arg(long, env = "TAX_DISPLAY_NAME", default_value = "VAT")]
    pub tax_display_name: String,

    /// Registered company number (Companies House or equivalent). Shown on invoices.
    #[arg(long, env = "COMPANY_NUMBER", default_value = "")]
    pub company_number: String,

    /// VAT / tax registration number. Shown on invoices when non-empty.
    #[arg(long, env = "VAT_NUMBER", default_value = "")]
    pub vat_number: String,

    /// Registered office address (single line; use `\n` for multiple lines).
    #[arg(long, env = "REGISTERED_OFFICE", default_value = "")]
    pub registered_office: String,

    // ── Refund Policy ──────────────────────────────────────────────────
    /// Days after which a "changed mind" refund is no longer eligible. Default: 30.
    #[arg(long, env = "REFUND_CHANGED_MIND_DAYS", default_value_t = 30)]
    pub refund_changed_mind_days: i64,

    /// Days after which a "quality"/"damaged" refund is no longer eligible. Default: 60.
    #[arg(long, env = "REFUND_QUALITY_DAYS", default_value_t = 60)]
    pub refund_quality_days: i64,

    /// Whether returned goods must be received before a refund is processed. Default: true.
    #[arg(long, env = "REFUND_REQUIRE_RETURN", default_value_t = true)]
    pub refund_require_return: bool,

    /// Refund amounts (GBP) at or below this threshold are auto-approved.
    /// `0` disables auto-approval (manual review for all). Default: 0.0.
    #[arg(long, env = "REFUND_AUTO_APPROVE_THRESHOLD", default_value_t = 0.0)]
    pub refund_auto_approve_threshold: f64,
}

impl Config {
    /// Map the `DB_*` tuning fields onto [`ecom_db::PoolConfig`] so brand
    /// binaries build pools from one source of truth instead of
    /// hand-rolling `PgPoolOptions` per binary.
    #[must_use]
    pub const fn pool_config(&self) -> ecom_db::PoolConfig {
        ecom_db::PoolConfig {
            max_connections: self.db_max_connections,
            min_connections: self.db_min_connections,
            acquire_timeout_secs: self.db_acquire_timeout_secs,
            idle_timeout_secs: self.db_idle_timeout_secs,
            max_lifetime_secs: self.db_max_lifetime_secs,
            statement_timeout_ms: self.db_statement_timeout_ms,
            // No dedicated env yet — engine default (30 s) stands.
            idle_in_transaction_timeout_ms: 30_000,
        }
    }
}

/// Fields that contain secrets and must be redacted in Debug output.
const SECRET_FIELDS: &[&str] = &[
    "database_url",
    "jwt_secret",
    "wallet_mnemonic",
    "sentry_dsn",
    "fena_webhook_secret",
    "fena_api_key",
    "fena_api_secret",
    "etherscan_api_key",
    "gocardless_access_token",
    "gocardless_webhook_secret",
    "stripe_secret_key",
    "stripe_webhook_secret",
    "resend_webhook_secret",
    "paypal_client_secret",
    "openai_api_key",
    "bacs_dd_api_key",
    "bacs_dd_webhook_secret",
    "wallid_api_key",
    "wallid_api_secret",
    "wallid_webhook_secret",
    "email_marketing_api_key",
    "meta_access_token",
    "tiktok_access_token",
];

/// Custom Debug implementation that redacts all secret fields.
/// Only non-sensitive configuration is shown; secrets are replaced with
/// `[REDACTED]` to prevent accidental exposure in logs.
#[allow(
    clippy::missing_fields_in_debug,
    reason = "secrets intentionally omitted"
)]
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("database_url", &"[REDACTED]")
            .field("jwt_secret", &"[REDACTED]")
            .field("port", &self.port)
            .field("cors_origins", &self.cors_origins)
            .field("sentry_dsn", &"[REDACTED]")
            .field("wallet_mnemonic", &"[REDACTED]")
            .field("redis_url", &self.redis_url)
            .field("admin_email", &self.admin_email)
            .field("contact_email", &self.contact_email)
            .field("public_base_url", &self.public_base_url)
            .field("referral_encryption_key", &"[REDACTED]")
            .field("referral_discount_percent", &self.referral_discount_percent)
            .field("rust_log", &self.rust_log)
            .field("storage_backend", &self.storage_backend)
            .field("db_max_connections", &self.db_max_connections)
            .field("db_min_connections", &self.db_min_connections)
            .field("db_statement_timeout_ms", &self.db_statement_timeout_ms)
            .field("gocardless_environment", &self.gocardless_environment)
            .field("wallid_api_base", &self.wallid_api_base)
            .field("fena_checkout_url", &self.fena_checkout_url)
            .field("paypal_environment", &self.paypal_environment)
            .field("brand_toml_path", &self.brand_toml_path)
            .field("tax_rate", &self.tax_rate)
            .field("tax_display_name", &self.tax_display_name)
            .field("company_number", &self.company_number)
            .field("vat_number", &self.vat_number)
            .field("registered_office", &self.registered_office)
            .field("_secrets_redacted", &SECRET_FIELDS.len())
            .finish()
    }
}

#[cfg(test)]
mod pool_config_tests {
    use super::*;

    #[test]
    fn pool_config_maps_db_tuning_fields() {
        let config = Config::try_parse_from([
            "test-server",
            "--database-url",
            "postgres://localhost/test",
            "--jwt-secret",
            "test-secret-that-is-long-enough-for-validation",
        ])
        .unwrap();
        let pool = config.pool_config();
        assert_eq!(pool.max_connections, config.db_max_connections);
        assert_eq!(pool.min_connections, config.db_min_connections);
        assert_eq!(pool.acquire_timeout_secs, config.db_acquire_timeout_secs);
        assert_eq!(pool.idle_timeout_secs, config.db_idle_timeout_secs);
        assert_eq!(pool.max_lifetime_secs, config.db_max_lifetime_secs);
        assert_eq!(pool.statement_timeout_ms, config.db_statement_timeout_ms);
        assert_eq!(pool.statement_timeout_ms, 15_000);
    }
}
