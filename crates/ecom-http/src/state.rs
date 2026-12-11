//! Application state shared across all route handlers.

use std::sync::Arc;

use crate::adapters::{
    ActivityFeedAdapter, AddressAdapter, AlertAdapter, AnalyticsAdapter, AuditAdapter,
    BatchAdapter, BlogAdapter, CatalogAdapter, CheckoutSessionAdapter, ClaimAdapter,
    CustomerAdapter, CustomerGroupAdapter, EmailLogAdapter, FeatureFlagAdapter, FenaAdapter,
    FraudAdapter, FxRatesAdapter, GdprAdapter, LoyaltyAdapter, NotificationPrefsAdapter,
    OrderAdapter, PayPalAdapter, PaymentAdapter, PromoAdapter, PurchaseOrderAdapter, RefundAdapter,
    ReviewAdapter, SeoBacklinkAdapter, SeoGlossaryAdapter, SeoInternalLinkAdapter,
    SeoRedirectAdapter, ShippingAdapter, StockAdjustmentAdapter, StripeAdapter,
    SubscriptionAdapter, TaxAdapter, TierPricingAdapter, UserAdapter, WallidAdapter,
    WishlistAdapter, WorkflowAdapter,
};
use crate::cache::CacheLayer;
use crate::circuit_breaker::CircuitBreakerRegistry;
use crate::config::Config;
use crate::ports::{
    ActivityFeedPort, AddressPort, AlertPort, AnalyticsPort, AuditPort, BatchPort, BlogPort,
    CatalogPort, CheckoutSessionPort, ClaimPort, CustomerGroupPort, CustomerPort, EmailLogPort,
    FeatureFlagPort, FenaPort, FraudPort, FxRatesPort, GdprPort, LoyaltyPort,
    NotificationPrefsPort, OrderPort, PayPalPort, PaymentPort, PromoPort, PurchaseOrderPort,
    RefundPort, ReviewPort, SeoBacklinkPort, SeoGlossaryPort, SeoInternalLinkPort, SeoRedirectPort,
    ShippingPort, StockAdjustmentPort, StripePort, SubscriptionPort, TaxPort, TierPricingPort,
    UserPort, WallidPort, WishlistPort, WorkflowPort,
};
use crate::services::stock_service::StockService;
use axum::extract::FromRef;
use ecom_core::BrandConfig;
use ecom_core::hooks::{
    PaymentConfirmation, PaymentConfirmedHook, UserRegistered, UserRegisteredHook,
};
use ecom_db::repositories::EmailLogRepo;
use ecom_email::EmailClient;
use ecom_email::templates::EmailGlobals;
use ecom_wallet::HdWallet;
use ecom_worker::{BrandInfo, EmailSender, JobQueue, NotificationService, SharedInvoiceSender};
use healthkit::HealthRegistry;
use rust_decimal::Decimal;
use sqlx::PgPool;

/// Shared application state.
#[derive(Clone)]
pub struct AppState {
    pool: PgPool,
    config: Config,
    brand_config: BrandConfig,
    wallet: Option<HdWallet>,
    email_client: Option<EmailClient>,
    email_sender: Option<EmailSender>,
    job_queue: Option<Arc<JobQueue>>,
    notifications: Option<NotificationService>,
    invoice_sender: Option<SharedInvoiceSender>,
    /// Brand context (name, legal entity, address, logo bytes) shared by the
    /// invoice email sender and the admin PDF-download endpoint.
    /// `Arc`-wrapped: `AppState` is deep-cloned per request by the axum
    /// middleware stack, and a plain `BrandInfo` copy (which owns an ~80 KB
    /// logo `Vec<u8>`) per clone was the root cause of the production OOMs
    /// (jemalloc extent-growth ratchet — see `kp_ecom docs/OOM_POSTMORTEM.md`).
    invoice_brand: Option<Arc<BrandInfo>>,
    email_globals: Option<Arc<EmailGlobals>>,
    /// Distributed Redis worker lock, when Redis is available. Shared with
    /// worker-spawning code and admin manual-trigger routes so every cycle
    /// (scheduled or manual) runs under the same single-instance lock.
    worker_lock: Option<ecom_worker::worker_lock::WorkerLock>,
    /// Realtime event hub (feature `realtime`): WebSocket/SSE fan-out of
    /// domain events. `None` when the brand binary has not installed one.
    #[cfg(feature = "realtime")]
    realtime_hub: Option<std::sync::Arc<ecom_realtime::Hub>>,
    /// Optional locker-hardware driver (see `ops_devices::driver`).
    /// `None` = simulated driver (door-open service acks instantly);
    /// `Some` = real/mocked hardware, consulted by door-open before the
    /// sim. Set via [`Self::with_tcn_driver`] behind `food_vending`.
    #[cfg(feature = "delivery")]
    tcn_driver: Option<std::sync::Arc<dyn ops_devices::driver::TcnDriver>>,
    /// Fulfilment strategies by method (see `ecom-fulfilment`). Empty by
    /// default: commerce brands keep today's admin-manual shipment flow
    /// untouched; food brands register strategies via
    /// [`Self::with_fulfilment_strategy`].
    fulfilment_strategies: std::sync::Arc<
        std::collections::HashMap<
            ecom_fulfilment::FulfilmentMethod,
            std::sync::Arc<dyn ecom_fulfilment::FulfilmentStrategy>,
        >,
    >,
    cache: CacheLayer,
    // Port trait objects
    catalog: Arc<dyn CatalogPort>,
    orders: Arc<dyn OrderPort>,
    users: Arc<dyn UserPort>,
    payments: Arc<dyn PaymentPort>,
    subscriptions: Arc<dyn SubscriptionPort>,
    batches: Arc<dyn BatchPort>,
    reviews: Arc<dyn ReviewPort>,
    blog: Arc<dyn BlogPort>,
    analytics: Arc<dyn AnalyticsPort>,
    shipping: Arc<dyn ShippingPort>,
    refunds: Arc<dyn RefundPort>,
    claims: Arc<dyn ClaimPort>,
    addresses: Arc<dyn AddressPort>,
    audit: Arc<dyn AuditPort>,
    gdpr: Arc<dyn GdprPort>,
    fena: Arc<dyn FenaPort>,
    /// Brand-extension hooks (set once by the brand binary after
    /// construction; empty = no brand policy). See `ecom_core::hooks`.
    payment_hooks: std::sync::OnceLock<Vec<std::sync::Arc<dyn PaymentConfirmedHook>>>,
    user_registered_hooks: std::sync::OnceLock<Vec<std::sync::Arc<dyn UserRegisteredHook>>>,
    user_email_verified_hooks:
        std::sync::OnceLock<Vec<std::sync::Arc<dyn ecom_core::hooks::UserEmailVerifiedHook>>>,
    /// Admin terminal feed (single-poller broadcast fanout).
    admin_feed: crate::admin_feed::AdminFeedHub,
    fx_rates: Arc<dyn FxRatesPort>,
    purchase_orders: Arc<dyn PurchaseOrderPort>,
    promo_codes: Arc<dyn PromoPort>,
    tax_rates: Arc<dyn TaxPort>,
    wishlist: Arc<dyn WishlistPort>,
    notification_prefs: Arc<dyn NotificationPrefsPort>,
    feature_flags: Arc<dyn FeatureFlagPort>,
    stripe: Arc<dyn StripePort>,
    fraud: Arc<dyn FraudPort>,
    loyalty: Arc<dyn LoyaltyPort>,
    paypal: Arc<dyn PayPalPort>,
    tier_pricing: Arc<dyn TierPricingPort>,
    customer_groups: Arc<dyn CustomerGroupPort>,
    wallid: Arc<dyn WallidPort>,
    checkout_sessions: Arc<dyn CheckoutSessionPort>,
    email_log: Arc<dyn EmailLogPort>,
    seo_redirects: Arc<dyn SeoRedirectPort>,
    seo_backlinks: Arc<dyn SeoBacklinkPort>,
    seo_internal_links: Arc<dyn SeoInternalLinkPort>,
    seo_glossary: Arc<dyn SeoGlossaryPort>,
    customers: Arc<dyn CustomerPort>,
    stock_adjustments: Arc<dyn StockAdjustmentPort>,
    delivery_runs: Arc<dyn crate::ports::DeliveryRunPort>,
    vendors: Arc<dyn crate::ports::VendorPort>,
    rider_profiles: Arc<dyn crate::ports::RiderProfilePort>,
    menu_item_ops: Arc<dyn crate::ports::MenuItemOpsPort>,
    bacs_dd: Arc<ecom_db::repositories::bacs_dd_repo::BacsDdRepo>,
    creator: Arc<ecom_db::repositories::creator_repo::CreatorRepo>,
    alerts: Arc<dyn AlertPort>,
    workflows: Arc<dyn WorkflowPort>,
    activity_feed: Arc<dyn ActivityFeedPort>,
    // Push notification port (FCM/APNs seam)
    push: Arc<dyn ecom_notify::PushPort>,
    circuit_breakers: CircuitBreakerRegistry,
    stock_service: StockService,
    /// Product image storage (disk by default; blobkit-backed when
    /// `STORAGE_BACKEND` says so).
    product_storage: Arc<dyn crate::storage::ProductStorage>,
    // ecom-auth: session store, MFA, lockout, verification, API keys
    auth_sessions: Arc<ecom_db::repositories::auth_repo::AuthSessionRepo>,
    mfa: Arc<ecom_db::repositories::auth_repo::MfaRepo>,
    login_attempts: Arc<ecom_db::repositories::auth_repo::LoginAttemptRepo>,
    email_verification: Arc<ecom_db::repositories::auth_repo::EmailVerificationRepo>,
    api_keys: Arc<ecom_db::repositories::api_key_repo::ApiKeyRepo>,
    email_changes: Arc<ecom_db::repositories::auth_repo::EmailChangeRepo>,
    store_credit: Arc<ecom_db::repositories::store_credit_repo::StoreCreditRepo>,
    token_secrets: ecom_auth::TokenSecrets,
    health_registry: HealthRegistry,
}

impl AppState {
    /// Create a new application state.
    ///
    /// If `brand.toml` exists at the configured path, it should be loaded
    /// by the binary and passed via `new_with_brand_config`. This constructor
    /// falls back to env-var-based config.
    pub async fn new(pool: PgPool, config: Config) -> Self {
        let brand_config = config_to_brand_config(&config);
        Box::pin(Self::build_state(pool, config, brand_config)).await
    }

    /// Create application state with an explicitly-provided `BrandConfig`.
    ///
    /// The binary should read `brand.toml`, parse it into a `BrandConfig`,
    /// override secrets from env vars, then call this constructor.
    pub async fn new_with_brand_config(
        pool: PgPool,
        config: Config,
        brand_config: BrandConfig,
    ) -> Self {
        Box::pin(Self::build_state(pool, config, brand_config)).await
    }

    /// Build the full `AppState` from a pool, `config`, and `brand_config`.
    #[allow(clippy::too_many_lines)]
    async fn build_state(pool: PgPool, config: Config, brand_config: BrandConfig) -> Self {
        let redis = if config.redis_url.is_empty() {
            None
        } else {
            Some(config.redis_url.as_str())
        };
        let cache = CacheLayer::new(redis).await;
        let stock_service = StockService::new(pool.clone());
        let product_storage = crate::storage::from_config(&config.storage_backend)
            .await
            .unwrap_or_else(|msg| panic!("FATAL: {msg}"));
        let token_secrets = ecom_auth::TokenSecrets::from_env();
        // Fail boot on weak token secrets: a short HS256 secret silently
        // yields forgeable session/reset/step-up tokens (historic behaviour
        // booted fine on a 1-char JWT_SECRET).
        if let Err(weak) = token_secrets.validate_strength() {
            panic!(
                "FATAL: token secret(s) shorter than 32 bytes: {}. \
                 Generate with: openssl rand -base64 48",
                weak.join(", ")
            );
        }
        let state = Self {
            auth_sessions: Arc::new(ecom_db::repositories::auth_repo::AuthSessionRepo::new(
                pool.clone(),
            )),
            mfa: Arc::new(ecom_db::repositories::auth_repo::MfaRepo::new(pool.clone())),
            login_attempts: Arc::new(ecom_db::repositories::auth_repo::LoginAttemptRepo::new(
                pool.clone(),
            )),
            email_verification: Arc::new(
                ecom_db::repositories::auth_repo::EmailVerificationRepo::new(pool.clone()),
            ),
            api_keys: Arc::new(ecom_db::repositories::api_key_repo::ApiKeyRepo::new(
                pool.clone(),
            )),
            email_changes: Arc::new(ecom_db::repositories::auth_repo::EmailChangeRepo::new(
                pool.clone(),
            )),
            store_credit: Arc::new(
                ecom_db::repositories::store_credit_repo::StoreCreditRepo::new(pool.clone()),
            ),
            token_secrets,
            catalog: Arc::new(CatalogAdapter::new(pool.clone())),
            orders: Arc::new(OrderAdapter::new(pool.clone())),
            users: Arc::new(UserAdapter::new(pool.clone())),
            payments: Arc::new(PaymentAdapter::new(pool.clone())),
            subscriptions: Arc::new(SubscriptionAdapter::new(pool.clone())),
            batches: Arc::new(BatchAdapter::new(pool.clone())),
            reviews: Arc::new(ReviewAdapter::new(pool.clone())),
            blog: Arc::new(BlogAdapter::new(pool.clone())),
            analytics: Arc::new(AnalyticsAdapter::new(pool.clone())),
            shipping: Arc::new(ShippingAdapter::new(pool.clone())),
            refunds: Arc::new(RefundAdapter::new(pool.clone())),
            claims: Arc::new(ClaimAdapter::new(pool.clone())),
            addresses: Arc::new(AddressAdapter::new(pool.clone())),
            audit: Arc::new(AuditAdapter::new(pool.clone())),
            gdpr: Arc::new(GdprAdapter::new(pool.clone())),
            fena: Arc::new(FenaAdapter::new(pool.clone())),
            payment_hooks: std::sync::OnceLock::new(),
            user_registered_hooks: std::sync::OnceLock::new(),
            user_email_verified_hooks: std::sync::OnceLock::new(),
            admin_feed: crate::admin_feed::AdminFeedHub::new(),
            fx_rates: Arc::new(FxRatesAdapter::new(pool.clone())),
            purchase_orders: Arc::new(PurchaseOrderAdapter::new(pool.clone())),
            promo_codes: Arc::new(PromoAdapter::new(pool.clone())),
            tax_rates: Arc::new(TaxAdapter::new(pool.clone())),
            wishlist: Arc::new(WishlistAdapter::new(pool.clone())),
            notification_prefs: Arc::new(NotificationPrefsAdapter::new(pool.clone())),
            feature_flags: Arc::new(FeatureFlagAdapter::new(pool.clone())),
            stripe: Arc::new(StripeAdapter::new(pool.clone())),
            fraud: Arc::new(FraudAdapter::new(pool.clone())),
            loyalty: Arc::new(LoyaltyAdapter::new(pool.clone())),
            paypal: Arc::new(PayPalAdapter::new(pool.clone())),
            tier_pricing: Arc::new(TierPricingAdapter::new(pool.clone())),
            customer_groups: Arc::new(CustomerGroupAdapter::new(pool.clone())),
            wallid: Arc::new(WallidAdapter::new(pool.clone())),
            checkout_sessions: Arc::new(CheckoutSessionAdapter::new(pool.clone())),
            email_log: Arc::new(EmailLogAdapter {
                repo: EmailLogRepo::new(pool.clone()),
            }),
            seo_redirects: Arc::new(SeoRedirectAdapter::new(pool.clone())),
            seo_backlinks: Arc::new(SeoBacklinkAdapter::new(pool.clone())),
            seo_internal_links: Arc::new(SeoInternalLinkAdapter::new(pool.clone())),
            seo_glossary: Arc::new(SeoGlossaryAdapter::new(pool.clone())),
            customers: Arc::new(CustomerAdapter::new(pool.clone())),
            stock_adjustments: Arc::new(StockAdjustmentAdapter::new(pool.clone())),
            delivery_runs: Arc::new(crate::adapters::DeliveryRunAdapter::new(pool.clone())),
            vendors: Arc::new(crate::adapters::VendorAdapter::new(pool.clone())),
            rider_profiles: Arc::new(crate::adapters::RiderProfileAdapter::new(pool.clone())),
            menu_item_ops: Arc::new(crate::adapters::MenuItemOpsAdapter::new(pool.clone())),
            bacs_dd: Arc::new(ecom_db::repositories::bacs_dd_repo::BacsDdRepo::new(
                pool.clone(),
            )),
            creator: Arc::new(ecom_db::repositories::creator_repo::CreatorRepo::new(
                pool.clone(),
            )),
            alerts: Arc::new(AlertAdapter::new(pool.clone())),
            workflows: Arc::new(WorkflowAdapter::new(pool.clone())),
            activity_feed: Arc::new(ActivityFeedAdapter::new(pool.clone())),
            pool,
            config,
            brand_config,
            wallet: None,
            email_client: None,
            email_sender: None,
            job_queue: None,
            notifications: None,
            invoice_sender: None,
            invoice_brand: None,
            email_globals: None,
            worker_lock: None,
            #[cfg(feature = "realtime")]
            realtime_hub: None,
            fulfilment_strategies: std::sync::Arc::new(std::collections::HashMap::new()),
            #[cfg(feature = "delivery")]
            tcn_driver: None,
            cache,
            circuit_breakers: CircuitBreakerRegistry::new(),
            stock_service,
            product_storage,
            push: Arc::new(ecom_notify::LogPushAdapter),
            health_registry: HealthRegistry::new(),
        };
        state.register_health_checks();
        state.spawn_realtime_bridge();
        state
    }

    /// Spawn the realtime push bridge (`LISTEN`/`NOTIFY` → broadcast).
    ///
    /// One dedicated connection per process; reconnects with backoff and
    /// never fails boot — watchers degrade to their poll backstop while
    /// the bridge is down. Skipped in tests (no live database listeners).
    fn spawn_realtime_bridge(&self) {
        if cfg!(test) {
            return;
        }
        // `LISTEN` needs a session-pinned connection; when the main URL is
        // a transaction pooler, `REALTIME_DATABASE_URL` points at a
        // session-mode endpoint instead. Falls back to the main URL.
        let url = self
            .config
            .realtime_database_url
            .clone()
            .unwrap_or_else(|| self.config.database_url.clone());
        tokio::spawn(crate::realtime_bridge::run_listener(url));
    }
    /// Register readiness probes against the health registry.
    ///
    /// - `database`: `SELECT 1` plus pool-pressure signal — `Degraded` past
    ///   85% utilization so load-shedding can act before exhaustion, and
    ///   `Unhealthy` when the database is unreachable.
    /// - `redis`: registered only when a Redis URL is configured; pings the
    ///   live cache backend.
    fn register_health_checks(&self) {
        let pool = self.pool.clone();
        self.health_registry.add_check("database", move || {
            let pool = pool.clone();
            async move {
                if sqlx::query("SELECT 1").execute(&pool).await.is_err() {
                    return Ok(healthkit::HealthStatus::Unhealthy);
                }
                let stats = ecom_db::pool_stats(&pool);
                let utilization = stats
                    .get("utilization")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0);
                if utilization > 0.85 {
                    Ok(healthkit::HealthStatus::Degraded)
                } else {
                    Ok(healthkit::HealthStatus::Healthy)
                }
            }
        });

        if !self.config.redis_url.is_empty() {
            let cache = self.cache.clone();
            let backend = cache.backend_name();
            self.health_registry.add_check("redis", move || {
                let cache = cache.clone();
                async move {
                    // Honesty signal: a configured Redis URL with a live
                    // memory backend means the replica is NOT sharing cache
                    // (split-brain risk) — Degraded, not Healthy, so
                    // dashboards and rollout gates notice.
                    if backend == "memory" {
                        return Ok(healthkit::HealthStatus::Degraded);
                    }
                    if cache.ping().await {
                        Ok(healthkit::HealthStatus::Healthy)
                    } else {
                        Ok(healthkit::HealthStatus::Unhealthy)
                    }
                }
            });
        }
    }

    /// Get the application config.
    #[must_use]
    pub const fn config(&self) -> &Config {
        &self.config
    }

    /// Get the brand configuration (public-safe subset via `.public()`).
    #[must_use]
    pub const fn brand_config(&self) -> &BrandConfig {
        &self.brand_config
    }

    /// Create application state with an HD wallet.
    #[must_use]
    pub fn with_wallet(mut self, wallet: HdWallet) -> Self {
        self.wallet = Some(wallet);
        self
    }

    /// Create application state with an email client.
    #[must_use]
    pub fn with_email(mut self, email_client: EmailClient) -> Self {
        self.email_client = Some(email_client);
        self
    }

    /// Set the email queue sender.
    #[must_use]
    pub fn with_email_sender(mut self, sender: EmailSender) -> Self {
        self.email_sender = Some(sender);
        self
    }

    /// Set the Redis job queue.
    #[must_use]
    pub fn with_job_queue(mut self, queue: Arc<JobQueue>) -> Self {
        self.job_queue = Some(queue);
        self
    }

    /// Set the notification service.
    #[must_use]
    pub fn with_notifications(mut self, notifications: NotificationService) -> Self {
        self.notifications = Some(notifications);
        self
    }

    /// Set the invoice sender (brand + email pipeline).
    #[must_use]
    pub fn with_invoice_sender(mut self, sender: SharedInvoiceSender) -> Self {
        self.invoice_sender = Some(sender);
        self
    }

    /// Set the shared invoice brand context (used by the admin PDF endpoint).
    #[must_use]
    pub fn with_invoice_brand(mut self, brand: BrandInfo) -> Self {
        self.invoice_brand = Some(Arc::new(brand));
        self
    }

    /// Get the shared invoice brand context, if configured.
    #[must_use]
    pub fn invoice_brand(&self) -> Option<&BrandInfo> {
        self.invoice_brand.as_deref()
    }

    /// Set the distributed worker lock (built once at startup from the Redis
    /// pool; `None` when Redis is unavailable).
    #[must_use]
    /// Install the realtime hub (feature `realtime`).
    #[cfg(feature = "realtime")]
    pub fn with_realtime_hub(mut self, hub: std::sync::Arc<ecom_realtime::Hub>) -> Self {
        self.realtime_hub = Some(hub);
        self
    }

    /// The installed realtime hub, if any (feature `realtime`).
    #[cfg(feature = "realtime")]
    pub const fn realtime_hub(&self) -> Option<&std::sync::Arc<ecom_realtime::Hub>> {
        self.realtime_hub.as_ref()
    }

    /// Register a fulfilment strategy (replaces any prior one for its
    /// method). Food brands register collection/dispatch/machine/locker
    /// strategies at boot.
    /// # Panics
    ///
    /// Panics if the strategies map has been shared (cloned) before
    /// boot completes — construction is single-threaded by design.
    #[must_use]
    /// Attach a fulfilment strategy.
    ///
    /// # Panics
    ///
    /// Panics if the strategy is already set (double-attach is a wiring bug).
    pub fn with_fulfilment_strategy(
        mut self,
        strategy: std::sync::Arc<dyn ecom_fulfilment::FulfilmentStrategy>,
    ) -> Self {
        Arc::get_mut(&mut self.fulfilment_strategies)
            .expect("strategies map is uniquely held during boot")
            .insert(strategy.method(), strategy);
        self
    }

    /// Install a locker-hardware driver (boot-only, before the state is
    /// shared). Without one, door-open uses the simulated driver.
    #[cfg(feature = "delivery")]
    #[must_use]
    pub fn with_tcn_driver(
        mut self,
        driver: std::sync::Arc<dyn ops_devices::driver::TcnDriver>,
    ) -> Self {
        self.tcn_driver = Some(driver);
        self
    }

    /// The installed locker-hardware driver, if any.
    #[cfg(feature = "delivery")]
    #[must_use]
    pub fn tcn_driver(&self) -> Option<std::sync::Arc<dyn ops_devices::driver::TcnDriver>> {
        self.tcn_driver.clone()
    }

    /// The registered strategy for `method`, if any.
    pub fn fulfilment_strategy(
        &self,
        method: &ecom_fulfilment::FulfilmentMethod,
    ) -> Option<std::sync::Arc<dyn ecom_fulfilment::FulfilmentStrategy>> {
        self.fulfilment_strategies.get(method).cloned()
    }

    /// Install the push notification port (FCM/APNs).
    #[must_use]
    pub fn with_push_port(mut self, push: Arc<dyn ecom_notify::PushPort>) -> Self {
        self.push = push;
        self
    }

    /// Get the push notification port.
    #[must_use]
    pub fn push_port(&self) -> &Arc<dyn ecom_notify::PushPort> {
        &self.push
    }

    #[must_use]
    pub fn with_worker_lock(mut self, lock: ecom_worker::worker_lock::WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Get the distributed worker lock, if Redis is available.
    #[must_use]
    pub const fn worker_lock(&self) -> Option<&ecom_worker::worker_lock::WorkerLock> {
        self.worker_lock.as_ref()
    }

    /// Set the email globals (built once at startup, shared across threads).
    #[must_use]
    pub fn with_email_globals(mut self, globals: Arc<EmailGlobals>) -> Self {
        self.email_globals = Some(globals);
        self
    }

    /// Get the email globals (if configured).
    #[must_use]
    pub const fn email_globals(&self) -> Option<&Arc<EmailGlobals>> {
        self.email_globals.as_ref()
    }

    /// Render an email template using the configured brand globals.
    ///
    /// Returns `None` when the email pipeline isn't wired up (no globals
    /// configured); callers should log and skip the email in that case.
    /// Returns `Some(Ok(html))` on success and `Some(Err(_))` on render
    /// failure. This is the single entry point for direct-send fallbacks
    /// in the HTTP layer.
    pub fn render_email<T: serde::Serialize>(
        &self,
        name: &str,
        data: &T,
    ) -> Option<Result<String, anyhow::Error>> {
        self.email_globals()
            .map(|g| ecom_email::templates::render(name, data, g))
    }

    /// Get the invoice sender (if configured).
    #[must_use]
    pub const fn invoice_sender(&self) -> Option<&SharedInvoiceSender> {
        self.invoice_sender.as_ref()
    }

    /// Get the database pool.
    #[must_use]
    pub const fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Get the HD wallet (if configured).
    #[must_use]
    pub const fn wallet(&self) -> Option<&HdWallet> {
        self.wallet.as_ref()
    }

    /// Get the email client (if configured).
    #[must_use]
    pub const fn email_client(&self) -> Option<&EmailClient> {
        self.email_client.as_ref()
    }

    /// Get the email queue sender (if configured).
    #[must_use]
    pub const fn email_sender(&self) -> Option<&EmailSender> {
        self.email_sender.as_ref()
    }

    /// Get the Redis job queue (if configured).
    #[must_use]
    pub const fn job_queue(&self) -> Option<&Arc<JobQueue>> {
        self.job_queue.as_ref()
    }

    /// Get the notification service (if configured).
    #[must_use]
    pub const fn notifications(&self) -> Option<&NotificationService> {
        self.notifications.as_ref()
    }

    /// Get the cache layer.
    #[must_use]
    pub const fn cache(&self) -> &CacheLayer {
        &self.cache
    }

    /// Get the catalog port.
    #[must_use]
    pub fn product_repo(&self) -> &Arc<dyn CatalogPort> {
        &self.catalog
    }

    /// Get the product image storage backend.
    #[must_use]
    pub fn product_storage(&self) -> &Arc<dyn crate::storage::ProductStorage> {
        &self.product_storage
    }

    /// Get the user port.
    #[must_use]
    pub fn user_repo(&self) -> &Arc<dyn UserPort> {
        &self.users
    }

    /// Get the batch port.
    #[must_use]
    pub fn batch_repo(&self) -> &Arc<dyn BatchPort> {
        &self.batches
    }

    /// Get the order port.
    #[must_use]
    pub fn order_repo(&self) -> &Arc<dyn OrderPort> {
        &self.orders
    }

    #[must_use]
    pub fn checkout_session_repo(&self) -> &Arc<dyn CheckoutSessionPort> {
        &self.checkout_sessions
    }

    /// Get the payment port.
    #[must_use]
    pub fn payment_repo(&self) -> &Arc<dyn PaymentPort> {
        &self.payments
    }

    /// Get the review port.
    #[must_use]
    pub fn review_repo(&self) -> &Arc<dyn ReviewPort> {
        &self.reviews
    }

    /// Get the analytics port.
    #[must_use]
    pub fn analytics_repo(&self) -> &Arc<dyn AnalyticsPort> {
        &self.analytics
    }

    /// Get the subscription port.
    #[must_use]
    pub fn subscription_repo(&self) -> &Arc<dyn SubscriptionPort> {
        &self.subscriptions
    }

    /// Get the blog port.
    #[must_use]
    pub fn blog_repo(&self) -> &Arc<dyn BlogPort> {
        &self.blog
    }

    /// Get the shipping port.
    #[must_use]
    pub fn shipping_repo(&self) -> &Arc<dyn ShippingPort> {
        &self.shipping
    }

    /// Get the refund port.
    #[must_use]
    pub fn refund_repo(&self) -> &Arc<dyn RefundPort> {
        &self.refunds
    }

    /// Get the shipping-claims port.
    #[must_use]
    pub fn claim_repo(&self) -> &Arc<dyn ClaimPort> {
        &self.claims
    }

    /// Get the FENA port.
    #[must_use]
    pub fn fena_repo(&self) -> &Arc<dyn FenaPort> {
        &self.fena
    }

    /// Register brand payment-confirmation hooks. Set once by the brand
    /// binary right after construction; later calls are ignored.
    pub fn set_payment_hooks(&self, hooks: Vec<std::sync::Arc<dyn PaymentConfirmedHook>>) {
        let _ = self.payment_hooks.set(hooks);
    }

    /// Register brand registration hooks. Set once; later calls ignored.
    pub fn set_user_registered_hooks(&self, hooks: Vec<std::sync::Arc<dyn UserRegisteredHook>>) {
        let _ = self.user_registered_hooks.set(hooks);
    }

    /// Cloned payment-hook list for workers constructed outside `AppState`
    /// (the on-chain poller gets hooks via its own builder).
    #[must_use]
    pub fn payment_hooks_cloned(&self) -> Vec<std::sync::Arc<dyn PaymentConfirmedHook>> {
        self.payment_hooks.get().cloned().unwrap_or_default()
    }

    /// Invoke every registered payment-confirmation hook. Warn-only:
    /// a hook failure must never fail the payment.
    pub async fn run_payment_confirmed(&self, ctx: &PaymentConfirmation) {
        if let Some(hooks) = self.payment_hooks.get() {
            for hook in hooks {
                hook.on_payment_confirmed(ctx).await;
            }
        }
    }

    /// Admin terminal feed hub (subscribe for SSE connections; the feed
    /// poller broadcasts into it).
    #[must_use]
    pub const fn admin_feed_hub(&self) -> &crate::admin_feed::AdminFeedHub {
        &self.admin_feed
    }

    /// Invoke every registered user-registered hook (warn-only).
    pub async fn run_user_registered(&self, user: &UserRegistered) {
        if let Some(hooks) = self.user_registered_hooks.get() {
            for hook in hooks {
                hook.on_user_registered(user).await;
            }
        }
    }

    /// Register brand email-verified hooks. Set once; later calls ignored.
    pub fn set_user_email_verified_hooks(
        &self,
        hooks: Vec<std::sync::Arc<dyn ecom_core::hooks::UserEmailVerifiedHook>>,
    ) {
        let _ = self.user_email_verified_hooks.set(hooks);
    }

    /// Invoke every registered email-verified hook (warn-only). Fired
    /// AFTER `mark_verified` — brand policy keyed on email identity is
    /// only sound once the email is proven (KP cycle 14, iteration 8).
    pub async fn run_user_email_verified(&self, user: &ecom_core::hooks::UserEmailVerified) {
        if let Some(hooks) = self.user_email_verified_hooks.get() {
            for hook in hooks {
                hook.on_user_email_verified(user).await;
            }
        }
    }

    /// Get the FX rates port.
    #[must_use]
    pub fn fx_rates_repo(&self) -> &Arc<dyn FxRatesPort> {
        &self.fx_rates
    }

    /// Get the address port.
    #[must_use]
    pub fn address_repo(&self) -> &Arc<dyn AddressPort> {
        &self.addresses
    }

    /// Get the audit port.
    #[must_use]
    pub fn audit_repo(&self) -> &Arc<dyn AuditPort> {
        &self.audit
    }

    /// Get the GDPR port.
    #[must_use]
    pub fn gdpr_repo(&self) -> &Arc<dyn GdprPort> {
        &self.gdpr
    }

    /// Get the purchase order port (B2B).
    #[must_use]
    pub fn purchase_order_repo(&self) -> &Arc<dyn PurchaseOrderPort> {
        &self.purchase_orders
    }

    /// Get the promo-code port.
    #[must_use]
    pub fn promo_repo(&self) -> &Arc<dyn PromoPort> {
        &self.promo_codes
    }

    /// Get the tax-rate port.
    #[must_use]
    pub fn tax_repo(&self) -> &Arc<dyn TaxPort> {
        &self.tax_rates
    }

    /// Get the wishlist port.
    #[must_use]
    pub fn wishlist_repo(&self) -> &Arc<dyn WishlistPort> {
        &self.wishlist
    }

    /// Get the notification-preferences port.
    #[must_use]
    pub fn notification_prefs(&self) -> &Arc<dyn NotificationPrefsPort> {
        &self.notification_prefs
    }

    /// Get the feature-flag port.
    #[must_use]
    pub fn feature_flags(&self) -> &Arc<dyn FeatureFlagPort> {
        &self.feature_flags
    }

    /// Get the Stripe payment port.
    #[must_use]
    pub fn stripe_repo(&self) -> &Arc<dyn StripePort> {
        &self.stripe
    }

    /// Get the fraud-scoring port.
    #[must_use]
    pub fn fraud_repo(&self) -> &Arc<dyn FraudPort> {
        &self.fraud
    }

    /// Get the loyalty port.
    #[must_use]
    pub fn loyalty_repo(&self) -> &Arc<dyn LoyaltyPort> {
        &self.loyalty
    }

    /// Get the `PayPal` port.
    #[must_use]
    pub fn paypal_repo(&self) -> &Arc<dyn PayPalPort> {
        &self.paypal
    }

    /// Get the tier-pricing port.
    #[must_use]
    pub fn tier_pricing(&self) -> &Arc<dyn TierPricingPort> {
        &self.tier_pricing
    }

    /// Get the customer-group port.
    #[must_use]
    pub fn customer_groups(&self) -> &Arc<dyn CustomerGroupPort> {
        &self.customer_groups
    }

    /// Get the Wallid payment port.
    #[must_use]
    pub fn wallid_repo(&self) -> &Arc<dyn WallidPort> {
        &self.wallid
    }

    /// Get the email log port (for admin email history queries).
    #[must_use]
    pub fn email_log_repo(&self) -> &Arc<dyn EmailLogPort> {
        &self.email_log
    }

    /// Get the SEO redirect port.
    #[must_use]
    pub fn seo_redirect_repo(&self) -> &Arc<dyn SeoRedirectPort> {
        &self.seo_redirects
    }

    /// Get the SEO backlink port.
    #[must_use]
    pub fn seo_backlink_repo(&self) -> &Arc<dyn SeoBacklinkPort> {
        &self.seo_backlinks
    }

    /// Get the SEO internal link port.
    #[must_use]
    pub fn seo_internal_link_repo(&self) -> &Arc<dyn SeoInternalLinkPort> {
        &self.seo_internal_links
    }

    /// Get the SEO glossary port.
    #[must_use]
    pub fn seo_glossary_repo(&self) -> &Arc<dyn SeoGlossaryPort> {
        &self.seo_glossary
    }

    /// Get the customer management port.
    #[must_use]
    pub fn customer_repo(&self) -> &Arc<dyn CustomerPort> {
        &self.customers
    }

    /// Get the stock adjustment port.
    #[must_use]
    pub fn stock_adjustment_repo(&self) -> &Arc<dyn StockAdjustmentPort> {
        &self.stock_adjustments
    }

    pub fn delivery_run_repo(&self) -> &Arc<dyn crate::ports::DeliveryRunPort> {
        &self.delivery_runs
    }

    pub fn vendor_repo(&self) -> &Arc<dyn crate::ports::VendorPort> {
        &self.vendors
    }

    pub fn rider_profile_repo(&self) -> &Arc<dyn crate::ports::RiderProfilePort> {
        &self.rider_profiles
    }

    pub fn menu_item_ops_repo(&self) -> &Arc<dyn crate::ports::MenuItemOpsPort> {
        &self.menu_item_ops
    }

    pub const fn bacs_dd_repo(&self) -> &Arc<ecom_db::repositories::bacs_dd_repo::BacsDdRepo> {
        &self.bacs_dd
    }

    pub const fn creator_repo(&self) -> &Arc<ecom_db::repositories::creator_repo::CreatorRepo> {
        &self.creator
    }

    /// Get the alert port.
    #[must_use]
    pub fn alert_repo(&self) -> &Arc<dyn AlertPort> {
        &self.alerts
    }

    /// Get the workflow automation port.
    #[must_use]
    pub fn workflow_repo(&self) -> &Arc<dyn WorkflowPort> {
        &self.workflows
    }

    /// Get the activity feed port.
    #[must_use]
    pub fn activity_feed_repo(&self) -> &Arc<dyn ActivityFeedPort> {
        &self.activity_feed
    }
    /// Get the circuit breaker registry (for payment provider resilience).
    #[must_use]
    pub const fn circuit_breakers(&self) -> &CircuitBreakerRegistry {
        &self.circuit_breakers
    }

    /// Get the stock service (for FIFO batch reservation/release/restore).
    #[must_use]
    pub const fn stock_service(&self) -> &StockService {
        &self.stock_service
    }

    /// Session store (ecom-auth port implementation).
    #[must_use]
    pub const fn auth_sessions(&self) -> &Arc<ecom_db::repositories::auth_repo::AuthSessionRepo> {
        &self.auth_sessions
    }

    /// MFA factor repository.
    #[must_use]
    pub const fn mfa(&self) -> &Arc<ecom_db::repositories::auth_repo::MfaRepo> {
        &self.mfa
    }

    /// Login-attempt lockout repository.
    #[must_use]
    pub const fn login_attempts(&self) -> &Arc<ecom_db::repositories::auth_repo::LoginAttemptRepo> {
        &self.login_attempts
    }

    /// Email-verification repository.
    #[must_use]
    pub const fn email_verification(
        &self,
    ) -> &Arc<ecom_db::repositories::auth_repo::EmailVerificationRepo> {
        &self.email_verification
    }

    /// API-key repository.
    #[must_use]
    pub const fn api_keys(&self) -> &Arc<ecom_db::repositories::api_key_repo::ApiKeyRepo> {
        &self.api_keys
    }

    /// Store credit (refund quota) repository.
    #[must_use]
    pub const fn store_credit(
        &self,
    ) -> &Arc<ecom_db::repositories::store_credit_repo::StoreCreditRepo> {
        &self.store_credit
    }

    /// Email-change (dual-confirm) repository.
    #[must_use]
    pub const fn email_changes(&self) -> &Arc<ecom_db::repositories::auth_repo::EmailChangeRepo> {
        &self.email_changes
    }

    /// Purpose-separated token signing secrets.
    #[must_use]
    pub const fn token_secrets(&self) -> &ecom_auth::TokenSecrets {
        &self.token_secrets
    }

    /// Get the health check registry (for readiness/liveness probes).
    #[must_use]
    pub const fn health_registry(&self) -> &HealthRegistry {
        &self.health_registry
    }
}

impl FromRef<AppState> for PgPool {
    fn from_ref(state: &AppState) -> Self {
        state.pool.clone()
    }
}

impl FromRef<AppState> for Config {
    fn from_ref(state: &AppState) -> Self {
        state.config.clone()
    }
}

/// Derive a [`BrandConfig`] from the legacy [`Config`] environment-based config.
///
/// This is a transitional bridge: eventually each brand will ship a `brand.toml`
/// file that provides a richer configuration. For now, we map the existing env
/// vars into the typed `BrandConfig` so the `/api/v1/tenant/config` endpoint
/// works immediately.
fn config_to_brand_config(config: &Config) -> BrandConfig {
    let domain = config
        .public_base_url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .to_string();

    // Derive a human-readable brand name from the domain.
    // e.g., "kingstonpeptides.com" → "Kingstonpeptides"
    //       "my-brand.com" → "My Brand"
    let raw_name = domain.split('.').next().unwrap_or("Brand");
    let brand_name = raw_name
        .replace(['-', '_'], " ")
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ");

    let mut brand = BrandConfig::minimal(&brand_name, &domain);
    brand.brand.legal_name = format!("{brand_name} Ltd");
    brand.contact.email.clone_from(&config.admin_email);
    brand.server.jwt_secret.clone_from(&config.jwt_secret);
    brand.server.database_url.clone_from(&config.database_url);
    brand.server.redis_url.clone_from(&config.redis_url);
    brand
        .server
        .wallet_mnemonic
        .clone_from(&config.wallet_mnemonic);
    brand
        .server
        .gocardless_token
        .clone_from(&config.gocardless_access_token);
    brand
        .server
        .gocardless_webhook_secret
        .clone_from(&config.gocardless_webhook_secret);
    brand
        .server
        .gocardless_creditor_id
        .clone_from(&config.gocardless_creditor_id);
    brand
        .server
        .fena_webhook_secret
        .clone_from(&config.fena_webhook_secret);
    brand.server.sentry_dsn.clone_from(&config.sentry_dsn);
    brand.server.admin_email.clone_from(&config.admin_email);
    brand
        .payments
        .etherscan_api_key
        .clone_from(&config.etherscan_api_key);
    brand.features.gocardless = !config.gocardless_access_token.is_empty();
    brand.features.fena = !config.fena_webhook_secret.is_empty();
    brand.features.wallid_payments = !config.wallid_api_key.is_empty();
    brand.features.stripe_payments = !config.stripe_secret_key.is_empty();
    brand.features.paypal_payments = !config.paypal_client_id.is_empty();
    brand.features.niftipay_payments = !config.niftipay_api_key.is_empty();
    brand.email.from_email.clone_from(&config.admin_email);

    brand
}

/// Build the invoice-pipeline brand info from `brand.toml`'s [`BrandConfig`].
///
/// The tax regime (`tax_rate`, `tax_display_name`) still comes from the legacy
/// env [`Config`] because `brand.toml` has no tax-rate field, and the PNG logo
/// bytes are supplied by the binary (they are baked in via `include_bytes!`).
/// Kept as a free function so the binary and the admin PDF endpoint share one
/// source of truth instead of three hand-rolled variants.
#[must_use]
pub fn brand_info_from_config(
    brand: &BrandConfig,
    config: &Config,
    logo: Option<Vec<u8>>,
) -> BrandInfo {
    let name = brand.brand.name.clone();
    let legal_name = if brand.brand.legal_name.is_empty() {
        name.clone()
    } else {
        brand.brand.legal_name.clone()
    };

    // Seller address from `[contact.address]`, expanding the ISO country code.
    let addr = &brand.contact.address;
    let mut address_lines: Vec<String> = Vec::new();
    for part in [
        &addr.line1,
        &addr.line2,
        &addr.city,
        &addr.region,
        &addr.postal_code,
    ] {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            address_lines.push(trimmed.to_string());
        }
    }
    if !addr.country.trim().is_empty() {
        address_lines.push(ecom_core::countries::country_name(&addr.country));
    }

    let email = if brand.contact.email.is_empty() {
        config.admin_email.clone()
    } else {
        brand.contact.email.clone()
    };

    let disclaimer = if brand.legal.disclaimer.is_empty() {
        "All products are strictly for research use only. Not for human consumption.".to_string()
    } else {
        brand.legal.disclaimer.clone()
    };

    // Resolve the terms URL to an absolute link (brand.toml stores `/terms`).
    let terms_url = {
        let t = &brand.legal.terms_url;
        if t.starts_with("http://") || t.starts_with("https://") {
            t.clone()
        } else {
            let base = config.public_base_url.trim_end_matches('/');
            let path = t.strip_prefix('/').unwrap_or(t);
            format!("{base}/{path}")
        }
    };

    BrandInfo {
        name,
        legal_name,
        email,
        address: address_lines.join("\n"),
        company_number: brand.legal.company_number.clone(),
        tax_rate: Decimal::from_str_exact(&format!("{}", config.tax_rate)).unwrap_or(Decimal::ZERO),
        tax_display_name: if config.tax_display_name.is_empty() {
            "VAT".to_string()
        } else {
            config.tax_display_name.clone()
        },
        currency: brand.currency.default.clone(),
        disclaimer,
        terms_url,
        logo: logo.map(Arc::from),
    }
}
