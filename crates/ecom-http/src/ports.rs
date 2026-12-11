//! Port traits for the hexagonal architecture.
//!
//! One trait per repository in `ecom_db::repositories`. Each trait mirrors the
//! concrete repo's public method signatures exactly, so the HTTP layer can
//! depend on abstractions instead of concrete types.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ecom_core::order_status::OrderStatus;
use ecom_db::repositories::product_repo::VariantRow;
use rust_decimal::Decimal;
use uuid::Uuid;

use ecom_core::filter::ListBatchesFilter;
use ecom_core::pagination::PaginationParams;
use ecom_db::repositories::{
    CreateOrderInput, activity_feed_repo, address_repo, alert_repo, api_key_repo, audit_repo,
    batch_repo, blog_repo, checkout_session_repo, claim_repo, customer_group_repo, customer_repo,
    delivery_run_repo, email_log_repo, feature_flag_repo, fena_repo, fraud_repo, fx_rates_repo,
    gdpr_repo, loyalty_repo, menu_item_ops_repo, notification_prefs_repo, order_repo, payment_repo,
    paypal_repo, po_repo, product_repo, promo_repo, refund_repo, review_repo, rider_repo,
    seo_backlink_repo, seo_glossary_repo, seo_internal_link_repo, seo_redirect_repo, shipping_repo,
    stripe_repo, subscription_repo, tax_repo, tier_pricing_repo, user_repo, vendor_repo,
    wallid_repo, wishlist_repo, workflow_repo,
};

// ── Product / catalog ──────────────────────────────────────────────

#[async_trait]
pub trait CatalogPort: Send + Sync {
    async fn list_active(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error>;
    async fn list_active_summary(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<product_repo::ProductListItem>, i64), sqlx::Error>;
    /// Vendor-scoped listing: that vendor's catalog plus first-party items.
    async fn list_active_summary_filtered(
        &self,
        page: i64,
        limit: i64,
        vendor: Option<Uuid>,
    ) -> Result<(Vec<product_repo::ProductListItem>, i64), sqlx::Error>;
    async fn list_all(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error>;
    /// Admin listing with an optional case-insensitive substring filter over
    /// name, slug, and alias arrays. `None` returns every product.
    async fn search_all(
        &self,
        search: Option<&str>,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error>;
    async fn find_by_slug(
        &self,
        slug: &str,
    ) -> Result<Option<product_repo::ProductWithVariants>, sqlx::Error>;
    async fn find_slug_redirect(&self, slug: &str) -> Result<Option<String>, sqlx::Error>;
    /// Product that previously owned a slug, if any — lets the admin reclaim
    /// a slug the product itself used before while still reserving slugs held
    /// by other products.
    async fn find_slug_owner(&self, slug: &str) -> Result<Option<Uuid>, sqlx::Error>;
    async fn search(
        &self,
        query: &str,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error>;
    async fn search_advanced(
        &self,
        params: &product_repo::AdvancedSearchParams<'_>,
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error>;
    async fn create(
        &self,
        input: product_repo::CreateProduct,
    ) -> Result<product_repo::ProductRow, sqlx::Error>;
    async fn update(
        &self,
        id: Uuid,
        input: product_repo::UpdateProduct,
    ) -> Result<product_repo::ProductRow, sqlx::Error>;
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error>;
    async fn search_fulltext(
        &self,
        query: &str,
        limit: i64,
    ) -> Result<Vec<product_repo::SearchResult>, sqlx::Error>;
    async fn search_suggest(
        &self,
        query: &str,
        limit: i64,
    ) -> Result<Vec<product_repo::SearchSuggestion>, sqlx::Error>;
    #[allow(clippy::too_many_arguments)]
    async fn search_with_filters(
        &self,
        query: Option<&str>,
        category: Option<&str>,
        min_price: Option<f64>,
        max_price: Option<f64>,
        sort_by: Option<&str>,
        page: i64,
        per_page: i64,
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error>;
    #[allow(clippy::too_many_arguments)]
    async fn search_with_filters_summary(
        &self,
        query: Option<&str>,
        category: Option<&str>,
        min_price: Option<f64>,
        max_price: Option<f64>,
        sort_by: Option<&str>,
        page: i64,
        per_page: i64,
        vendor: Option<Uuid>,
    ) -> Result<(Vec<product_repo::ProductListItem>, i64), sqlx::Error>;
    async fn find_by_id(&self, id: Uuid) -> Result<Option<product_repo::ProductRow>, sqlx::Error>;
    async fn exists(&self, id: Uuid) -> Result<bool, sqlx::Error>;
    async fn list_variants_by_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<product_repo::VariantRow>, sqlx::Error>;
    async fn list_variants_by_product_ids(
        &self,
        product_ids: &[Uuid],
    ) -> Result<Vec<product_repo::VariantRow>, sqlx::Error>;
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    async fn create_variant(
        &self,
        product_id: Uuid,
        name: &str,
        sku: &str,
        price: Decimal,
        stock: i32,
        mass: Option<i16>,
        compare_at_price: Option<Decimal>,
        image_url: Option<&str>,
        is_vegetarian: Option<bool>,
        is_vegan: Option<bool>,
        is_halal: Option<bool>,
        is_gluten_free: Option<bool>,
    ) -> Result<product_repo::VariantRow, sqlx::Error>;
    #[allow(clippy::too_many_arguments)]
    async fn update_variant(
        &self,
        id: Uuid,
        name: Option<&str>,
        sku: Option<&str>,
        price: Option<Decimal>,
        stock: Option<i32>,
        is_active: Option<bool>,
        mass: Option<i16>,
        image_url: Option<&str>,
        compare_at_price: Option<Decimal>,
        is_vegetarian: Option<bool>,
        is_vegan: Option<bool>,
        is_halal: Option<bool>,
        is_gluten_free: Option<bool>,
        allergens: Option<Vec<String>>,
    ) -> Result<product_repo::VariantRow, sqlx::Error>;
    async fn delete_variant(&self, id: Uuid) -> Result<bool, sqlx::Error>;
    async fn toggle_variant_active(&self, id: Uuid) -> Result<bool, sqlx::Error>;
    async fn recalculate_display_fields(&self, product_id: Uuid) -> Result<(), sqlx::Error>;
    async fn get_variant_stock(&self, id: Uuid) -> Result<Option<i32>, sqlx::Error>;
    async fn fetch_variants_active_by_ids(
        &self,
        ids: &[Uuid],
    ) -> Result<Vec<product_repo::VariantForOrder>, sqlx::Error>;
    /// Extras catalog for a set of products (validation + pricing).
    async fn fetch_extras_for_products(
        &self,
        product_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid, String, Decimal)>, sqlx::Error>;
    /// Admin: all extras for one product.
    async fn list_extras_for_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<(Uuid, String, Decimal, i32, bool)>, sqlx::Error>;
    /// Admin: create an extra; returns the new id.
    async fn create_extra(
        &self,
        product_id: Uuid,
        name: &str,
        price: Decimal,
        sort: i32,
    ) -> Result<Uuid, sqlx::Error>;
    /// Admin: deactivate an extra. Returns false when already inactive.
    async fn deactivate_extra(&self, extra_id: Uuid) -> Result<bool, sqlx::Error>;

    /// Modifier groups (with options) for a set of products (order
    /// validation + pricing).
    async fn fetch_modifier_groups_for_products(
        &self,
        product_ids: &[Uuid],
    ) -> Result<Vec<product_repo::ModifierGroupSummary>, sqlx::Error>;
    /// Attach active modifier groups to each product (menu surface).
    async fn attach_modifier_groups(
        &self,
        rows: &mut [product_repo::ProductListItem],
    ) -> Result<(), sqlx::Error>;
    /// Admin: all groups (with options) for one product.
    async fn list_modifier_groups_for_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<product_repo::ModifierGroupSummary>, sqlx::Error>;
    /// Admin: create a group; returns the new id.
    async fn create_modifier_group(
        &self,
        product_id: Uuid,
        name: &str,
        required: bool,
        min_select: i32,
        max_select: i32,
        sort: i32,
    ) -> Result<Uuid, sqlx::Error>;
    /// Admin: update a group's mutable fields. Returns false when the
    /// id does not exist.
    async fn update_modifier_group(
        &self,
        group_id: Uuid,
        update: &product_repo::ModifierGroupUpdate,
    ) -> Result<bool, sqlx::Error>;
    /// Admin: create an option in a group; returns the new id.
    async fn create_modifier_option(
        &self,
        group_id: Uuid,
        name: &str,
        price_delta: Decimal,
        sort: i32,
    ) -> Result<Uuid, sqlx::Error>;
    /// Admin: update an option. Returns false when the id does not exist.
    async fn update_modifier_option(
        &self,
        option_id: Uuid,
        name: &str,
        price_delta: Decimal,
        sort: i32,
        is_active: bool,
    ) -> Result<bool, sqlx::Error>;
    /// Admin: deactivate a group. Returns false when already inactive.
    async fn deactivate_modifier_group(&self, group_id: Uuid) -> Result<bool, sqlx::Error>;
    /// Admin: deactivate an option. Returns false when already inactive.
    async fn deactivate_modifier_option(&self, option_id: Uuid) -> Result<bool, sqlx::Error>;

    async fn find_variant_by_sku(
        &self,
        sku: &str,
    ) -> Result<Option<product_repo::VariantForOrder>, sqlx::Error>;
    async fn fetch_variant_prices_by_ids(
        &self,
        ids: &[Uuid],
    ) -> Result<Vec<product_repo::VariantPriceCheck>, sqlx::Error>;
    async fn get_images(&self, id: Uuid) -> Result<Option<serde_json::Value>, sqlx::Error>;
    async fn update_images(
        &self,
        id: Uuid,
        images: &serde_json::Value,
    ) -> Result<bool, sqlx::Error>;

    async fn clear_variant_image(
        &self,
        variant_id: Uuid,
    ) -> Result<Option<VariantRow>, sqlx::Error>;
    async fn update_rankings(
        &self,
        updates: &[product_repo::RankingUpdate],
    ) -> Result<(), sqlx::Error>;
    async fn set_rankings(&self, ranked_ids: &[Uuid]) -> Result<(), sqlx::Error>;
    async fn list_for_rankings(&self) -> Result<Vec<product_repo::RankingProductRow>, sqlx::Error>;
    async fn list_popular(&self, limit: i64) -> Result<Vec<product_repo::ProductRow>, sqlx::Error>;
    async fn list_low_stock(
        &self,
        threshold: i32,
    ) -> Result<Vec<product_repo::LowStockItem>, sqlx::Error>;
    async fn find_full_by_slug(
        &self,
        slug: &str,
    ) -> Result<Vec<product_repo::VariantBatchRow>, sqlx::Error>;
    async fn get_related_variants(
        &self,
        variant_id: Uuid,
        limit: i64,
    ) -> Result<Vec<product_repo::ProductSummary>, sqlx::Error>;
    async fn get_popular_by_category(
        &self,
        category: &str,
        limit: i64,
    ) -> Result<Vec<product_repo::ProductSummary>, sqlx::Error>;
    async fn refresh_co_purchase_view(&self) -> Result<(), sqlx::Error>;
}

// ── Orders ─────────────────────────────────────────────────────────

#[async_trait]
pub trait OrderPort: Send + Sync {
    async fn list(
        &self,
        filters: &order_repo::OrderFilters,
    ) -> Result<(Vec<order_repo::OrderRow>, i64), sqlx::Error>;
    async fn find_by_id(&self, id: Uuid) -> Result<Option<order_repo::OrderRow>, sqlx::Error>;
    async fn get_items(&self, order_id: Uuid)
    -> Result<Vec<order_repo::OrderItemRow>, sqlx::Error>;
    async fn update_status(
        &self,
        id: Uuid,
        status: &str,
    ) -> Result<order_repo::OrderRow, sqlx::Error>;
    /// Lifecycle-validated, atomically claimed transition (see
    /// `OrderRepo::update_status_checked`). `Ok(false)` = refused.
    async fn update_status_checked(&self, id: Uuid, to: OrderStatus) -> Result<bool, sqlx::Error>;
    /// Record that the customer reported their wire transfer as sent
    /// (idempotent — `false` when already reported).
    async fn mark_wire_payment_reported(
        &self,
        order_id: Uuid,
        reported_at: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error>;
    /// Record that the "order shipped" email was manually sent.
    async fn mark_shipping_email_sent(&self, order_id: Uuid) -> Result<(), sqlx::Error>;
    /// Record that the "order delivered" email was manually sent.
    async fn mark_delivered_email_sent(&self, order_id: Uuid) -> Result<(), sqlx::Error>;
    async fn find_by_token(&self, token: Uuid)
    -> Result<Option<order_repo::OrderRow>, sqlx::Error>;
    async fn list_by_user_id(
        &self,
        user_id: Uuid,
        page: u32,
        per_page: u32,
    ) -> Result<(Vec<order_repo::OrderRow>, i64), sqlx::Error>;
    async fn find_by_user_id_and_order_number(
        &self,
        user_id: Uuid,
        order_number: &str,
    ) -> Result<Option<order_repo::OrderRow>, sqlx::Error>;
    async fn find_by_email_and_order_number(
        &self,
        email: &str,
        order_number: &str,
    ) -> Result<Option<order_repo::OrderRow>, sqlx::Error>;
    async fn list_by_email(&self, email: &str) -> Result<Vec<order_repo::OrderRow>, sqlx::Error>;
    async fn export(
        &self,
        status: Option<&str>,
        from_date: Option<&str>,
        to_date: Option<&str>,
    ) -> Result<Vec<order_repo::OrderRow>, sqlx::Error>;
    async fn cancel(&self, id: Uuid) -> Result<order_repo::OrderRow, sqlx::Error>;
    /// Atomically insert an order, its line items, optional promo usage,
    /// and optional affiliate referral in a single transaction.
    async fn create_order_with_items(
        &self,
        input: &CreateOrderInput<'_>,
    ) -> Result<(Uuid, String, Uuid), sqlx::Error>;
    async fn find_brief_by_payment_id(
        &self,
        payment_id: Uuid,
    ) -> Result<
        Option<(
            Uuid,
            String,
            String,
            String,
            Decimal,
            Decimal,
            String,
            String,
            DateTime<Utc>,
            Option<serde_json::Value>,
        )>,
        sqlx::Error,
    >;
    async fn mark_paid_by_payment_id_if_pending(
        &self,
        payment_id: Uuid,
    ) -> Result<u64, sqlx::Error>;
    /// Atomically claim an unpaid order for payment confirmation.
    async fn mark_paid_if_unpaid(
        &self,
        order_id: Uuid,
        provider: &str,
    ) -> Result<bool, sqlx::Error>;
    async fn create_subscription_cycle_order(
        &self,
        order_number: &str,
        total: Decimal,
        secure_token: Uuid,
        user_id: Uuid,
    ) -> Result<Uuid, sqlx::Error>;
    async fn create_subscription_cycle_order_item(
        &self,
        order_id: Uuid,
        quantity: i32,
        variant_id: Uuid,
    ) -> Result<(), sqlx::Error>;
    async fn find_order_number_by_id(&self, order_id: Uuid) -> Result<String, sqlx::Error>;
    /// Look up the locale from the customer's most recent order.
    /// Used as a fallback for subscription-cycle orders (created by the worker
    /// with no locale in hand) so the invoice email can be sent in the
    /// customer's preferred language. Returns `None` if the customer has no
    /// prior orders.
    async fn find_locale_by_email(&self, email: &str) -> Result<Option<String>, sqlx::Error>;
    async fn find_abandoned_carts(
        &self,
        cutoff: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<order_repo::AbandonedCartCandidate>, sqlx::Error>;
    async fn list_abandoned_carts(
        &self,
        cutoff: DateTime<Utc>,
        filters: &order_repo::AbandonedCartFilters,
    ) -> Result<(Vec<order_repo::AbandonedCartCandidate>, i64), sqlx::Error>;
    async fn mark_abandoned_reminder_sent(&self, order_id: Uuid) -> Result<(), sqlx::Error>;
    async fn get_abandoned_promo_id(&self, order_id: Uuid) -> Result<Option<Uuid>, sqlx::Error>;
    async fn attach_abandoned_promo(
        &self,
        order_id: Uuid,
        promo_id: Uuid,
    ) -> Result<bool, sqlx::Error>;
    #[allow(clippy::too_many_arguments)]
    async fn redeem_abandoned_promo(
        &self,
        order_id: Uuid,
        promo_id: Uuid,
        promo_code: &str,
        user_email: &str,
        discount_amount: Decimal,
        new_total: Decimal,
        new_display_total: Decimal,
    ) -> Result<order_repo::RecoveryRedeemOutcome, sqlx::Error>;
    async fn anonymize_old_orders(&self) -> Result<u64, sqlx::Error>;
    async fn link_guest_orders(&self, email: &str, user_id: Uuid) -> Result<u64, sqlx::Error>;
    async fn paid_crypto_orders_without_cashback(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<(Uuid, String, Decimal)>, sqlx::Error>;
}

// ── Users ──────────────────────────────────────────────────────────

#[async_trait]
pub trait UserPort: Send + Sync {
    async fn find_by_email(&self, email: &str) -> Result<Option<user_repo::UserRow>, sqlx::Error>;
    async fn create(
        &self,
        email: &str,
        password_hash: &str,
        role: &str,
        first_name: &str,
        last_name: &str,
    ) -> Result<user_repo::UserRow, sqlx::Error>;
    async fn update_last_login(&self, id: Uuid) -> Result<(), sqlx::Error>;
    async fn find_by_id(&self, id: Uuid) -> Result<Option<user_repo::UserRow>, sqlx::Error>;
    async fn update_profile(
        &self,
        id: Uuid,
        first_name: &str,
        last_name: &str,
    ) -> Result<user_repo::UserRow, sqlx::Error>;
    async fn update_password(&self, id: Uuid, password_hash: &str) -> Result<(), sqlx::Error>;
    async fn update_email(&self, id: Uuid, new_email: &str) -> Result<(), sqlx::Error>;
    async fn find_ids_by_email(&self, email: &str) -> Result<Vec<Uuid>, sqlx::Error>;
    async fn anonymize_by_email(
        &self,
        anonymized_email: &str,
        email: &str,
    ) -> Result<(), sqlx::Error>;
    async fn create_vendor_staff(
        &self,
        email: &str,
        password_hash: &str,
        vendor_id: Uuid,
        first_name: &str,
        last_name: &str,
    ) -> Result<user_repo::UserRow, sqlx::Error>;
}

// ── Payments ───────────────────────────────────────────────────────

#[async_trait]
pub trait PaymentPort: Send + Sync {
    async fn find_pending_order_by_token(
        &self,
        token: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal)>, sqlx::Error>;
    #[allow(clippy::too_many_arguments)]
    async fn insert_payment(
        &self,
        order_id: Uuid,
        coin: &str,
        amount: Decimal,
        wallet_address: &str,
        payment_address: &str,
        required_confirmations: i32,
        expires_at: DateTime<Utc>,
        exchange_rate: Decimal,
        network: &str,
    ) -> Result<Uuid, sqlx::Error>;
    async fn find_basic_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<payment_repo::PaymentBasic>, sqlx::Error>;
    async fn find_stream_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<payment_repo::PaymentBasic>, sqlx::Error>;
    async fn list_combined(
        &self,
        limit: i64,
        offset: i64,
        exclude_test: bool,
    ) -> Result<Vec<payment_repo::PaymentRow>, sqlx::Error>;
    async fn count_combined(&self, exclude_test: bool) -> Result<i64, sqlx::Error>;
    async fn list_pending_combined(&self) -> Result<Vec<payment_repo::PaymentRow>, sqlx::Error>;
    async fn stats(&self) -> Result<payment_repo::PaymentStats, sqlx::Error>;
    async fn find_pending_for_polling(
        &self,
        limit: i64,
    ) -> Result<Vec<payment_repo::PendingPayment>, sqlx::Error>;
    async fn update_confirmation_status(
        &self,
        payment_id: Uuid,
        confirmations: i32,
        tx_hash: Option<&str>,
        status: &str,
    ) -> Result<(), sqlx::Error>;
    async fn get_required_confirmations(&self, payment_id: Uuid) -> Result<i32, sqlx::Error>;
    async fn find_payment_notification_info(
        &self,
        payment_id: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal, i32)>, sqlx::Error>;
    async fn find_latest_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal, i32)>, sqlx::Error>;
    async fn list_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Vec<payment_repo::PaymentDetailRow>, sqlx::Error>;
    async fn expire_pending(&self) -> Result<u64, sqlx::Error>;
}

// ── Subscriptions ──────────────────────────────────────────────────

#[async_trait]
pub trait SubscriptionPort: Send + Sync {
    async fn create(
        &self,
        user_id: Uuid,
        variant_id: Uuid,
        quantity: i32,
        cadence_days: i32,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error>;
    async fn list(
        &self,
        filters: &subscription_repo::SubscriptionFilters,
    ) -> Result<(Vec<subscription_repo::SubscriptionRow>, i64), sqlx::Error>;
    async fn find_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<subscription_repo::SubscriptionRow>, sqlx::Error>;
    async fn get_cycles(
        &self,
        subscription_id: Uuid,
    ) -> Result<Vec<subscription_repo::SubscriptionCycleRow>, sqlx::Error>;
    async fn update_status(
        &self,
        id: Uuid,
        status: &str,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error>;
    async fn pause(
        &self,
        id: Uuid,
        paused_until: DateTime<Utc>,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error>;
    async fn cancel(&self, id: Uuid) -> Result<subscription_repo::SubscriptionRow, sqlx::Error>;
    async fn set_mandate_id(&self, id: Uuid, mandate_id: String) -> Result<(), sqlx::Error>;
    async fn clear_mandate_id(&self, mandate_id: &str) -> Result<u64, sqlx::Error>;
    async fn update_details(
        &self,
        id: Uuid,
        quantity: i32,
        cadence_days: i32,
        price_locked: Decimal,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error>;
    async fn trigger_billing(&self, id: Uuid) -> Result<(), sqlx::Error>;
    async fn list_by_user_id(
        &self,
        user_id: Uuid,
        page: u32,
        per_page: u32,
    ) -> Result<(Vec<subscription_repo::SubscriptionRow>, i64), sqlx::Error>;
    async fn find_due_for_billing(
        &self,
        limit: i64,
    ) -> Result<Vec<subscription_repo::SubscriptionRow>, sqlx::Error>;
    async fn find_past_due(
        &self,
        limit: i64,
    ) -> Result<Vec<subscription_repo::SubscriptionRow>, sqlx::Error>;
    async fn find_resumable(
        &self,
        limit: i64,
    ) -> Result<Vec<subscription_repo::SubscriptionRow>, sqlx::Error>;
    async fn create_cycle(
        &self,
        subscription_id: Uuid,
        cycle_number: i32,
    ) -> Result<subscription_repo::SubscriptionCycleRow, sqlx::Error>;
    async fn next_cycle_number(&self, subscription_id: Uuid) -> Result<i32, sqlx::Error>;
    async fn mark_cycle_paid(
        &self,
        cycle_id: Uuid,
        order_id: Uuid,
    ) -> Result<subscription_repo::SubscriptionCycleRow, sqlx::Error>;
    async fn mark_cycle_failed(
        &self,
        cycle_id: Uuid,
    ) -> Result<subscription_repo::SubscriptionCycleRow, sqlx::Error>;
    async fn advance_next_cycle(
        &self,
        id: Uuid,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error>;
    async fn mark_past_due(
        &self,
        id: Uuid,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error>;
    async fn mark_expired(
        &self,
        id: Uuid,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error>;
    async fn resume(&self, id: Uuid) -> Result<subscription_repo::SubscriptionRow, sqlx::Error>;
    async fn variant_exists_and_active(&self, variant_id: Uuid) -> Result<bool, sqlx::Error>;
    async fn has_active_subscription(
        &self,
        user_id: Uuid,
        variant_id: Uuid,
    ) -> Result<bool, sqlx::Error>;
    async fn get_subscription_product_info(
        &self,
        subscription_id: Uuid,
    ) -> Result<Option<(String, String)>, sqlx::Error>;
    async fn find_pending_payment_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<subscription_repo::PendingOrderPayment>, sqlx::Error>;
    #[allow(clippy::too_many_arguments)]
    async fn insert_gocardless_payment(
        &self,
        order_id: Uuid,
        gocardless_payment_id: &str,
        mandate_id: &str,
        redirect_flow_id: &str,
        amount: Decimal,
        status: &str,
        charge_date: chrono::NaiveDate,
    ) -> Result<Uuid, sqlx::Error>;
    async fn insert_gocardless_payment_ibp(
        &self,
        order_id: Uuid,
        gocardless_payment_id: &str,
        mandate_id: &str,
        amount: Decimal,
        status: &str,
    ) -> Result<Uuid, sqlx::Error>;
    async fn find_subscription_id_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<Uuid>, sqlx::Error>;
    async fn get_payment_status(
        &self,
        order_id: Uuid,
    ) -> Result<Option<subscription_repo::GoCardlessPaymentStatus>, sqlx::Error>;
    async fn mark_payment_confirmed(&self, gocardless_payment_id: &str) -> Result<(), sqlx::Error>;
    async fn mark_payment_failed(&self, gocardless_payment_id: &str) -> Result<(), sqlx::Error>;
    async fn mark_payment_submitted(&self, gocardless_payment_id: &str) -> Result<(), sqlx::Error>;
    async fn mark_order_paid_by_payment(
        &self,
        gocardless_payment_id: &str,
    ) -> Result<Option<Uuid>, sqlx::Error>;
    async fn get_order_id_by_payment(
        &self,
        gocardless_payment_id: &str,
    ) -> Result<Option<Uuid>, sqlx::Error>;
    async fn get_order_email_info(
        &self,
        order_id: Uuid,
    ) -> Result<Option<subscription_repo::OrderEmailInfo>, sqlx::Error>;
    async fn find_invoice_email_info(
        &self,
        order_id: Uuid,
        subscription_id: Uuid,
    ) -> Result<Option<(String, String, String, String, i32, String, String, String)>, sqlx::Error>;
    async fn insert_gocardless_mandate_payment(
        &self,
        order_id: Uuid,
        gocardless_payment_id: &str,
        mandate_id: &str,
        amount: Decimal,
        status: &str,
        charge_date: chrono::NaiveDate,
    ) -> Result<(), sqlx::Error>;
}
// ── Batches ────────────────────────────────────────────────────────

#[async_trait]
pub trait BatchPort: Send + Sync {
    async fn list(
        &self,
        filter: &ListBatchesFilter,
        pag: &PaginationParams,
        include_deleted: bool,
    ) -> Result<(Vec<batch_repo::BatchRow>, i64), sqlx::Error>;
    async fn find_by_id(
        &self,
        id: Uuid,
        include_deleted: bool,
    ) -> Result<Option<batch_repo::BatchRow>, sqlx::Error>;
    async fn list_expiring(&self, days: i32) -> Result<Vec<batch_repo::BatchRow>, sqlx::Error>;
    async fn create(
        &self,
        input: batch_repo::CreateBatch,
    ) -> Result<batch_repo::BatchRow, sqlx::Error>;
    async fn update(
        &self,
        id: Uuid,
        input: batch_repo::UpdateBatch,
    ) -> Result<batch_repo::BatchRow, sqlx::Error>;
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error>;
    async fn get_variant_stock(
        &self,
        variant_id: Uuid,
    ) -> Result<Vec<batch_repo::BatchVariantStockRow>, sqlx::Error>;
    async fn get_batch_with_certificates(
        &self,
        batch_id: Uuid,
        include_deleted: bool,
    ) -> Result<Option<batch_repo::BatchRow>, sqlx::Error>;
    async fn update_batch_status_with_history(
        &self,
        batch_id: Uuid,
        new_status: &str,
        user_id: &str,
    ) -> Result<batch_repo::BatchRow, sqlx::Error>;
    async fn get_latest_coa_for_variant(
        &self,
        variant_id: Uuid,
    ) -> Result<Option<batch_repo::CoaUrls>, sqlx::Error>;
    async fn recalculate_variant_stock(&self) -> Result<u64, sqlx::Error>;
    async fn list_by_product_variant(
        &self,
        product_variant_id: Uuid,
    ) -> Result<Vec<batch_repo::BatchRow>, sqlx::Error>;
    async fn list_critical_expiry(&self) -> Result<Vec<batch_repo::BatchRow>, sqlx::Error>;
    async fn list_warning_expiry(&self) -> Result<Vec<batch_repo::BatchRow>, sqlx::Error>;
    async fn list_info_expiry(&self) -> Result<Vec<batch_repo::BatchRow>, sqlx::Error>;
    async fn update_coa_document(&self, batch_id: Uuid, url: &str) -> Result<(), sqlx::Error>;
    async fn get_coa_document(&self, batch_id: Uuid)
    -> Result<Option<Option<String>>, sqlx::Error>;
    async fn list_expiring_alerts(
        &self,
        days: i32,
    ) -> Result<Vec<batch_repo::ExpiringBatchAlert>, sqlx::Error>;
    async fn update_coa_field(
        &self,
        id: Uuid,
        column: &str,
        url: &str,
    ) -> Result<batch_repo::BatchRow, sqlx::Error>;
    async fn get_expiring_batches_with_alerts(
        &self,
        days_until_expiry: i32,
    ) -> Result<Vec<batch_repo::ExpiringBatchWithAlert>, sqlx::Error>;
    async fn find_by_batch_number(
        &self,
        batch_number: &str,
    ) -> Result<Option<batch_repo::BatchLookupRow>, sqlx::Error>;
    async fn append_status_history(
        &self,
        batch_id: Uuid,
        status: &str,
        user_id: &str,
    ) -> Result<(), sqlx::Error>;
    async fn count_by_status(&self) -> Result<Vec<batch_repo::BatchStatusCount>, sqlx::Error>;
    async fn summary(&self) -> Result<batch_repo::BatchSummary, sqlx::Error>;
}

// ── Reviews ────────────────────────────────────────────────────────

#[async_trait]
pub trait ReviewPort: Send + Sync {
    async fn list_approved(
        &self,
        product_id: Uuid,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<review_repo::ReviewRow>, i64, Decimal), sqlx::Error>;
    async fn get_product_reviews_with_stats(
        &self,
        product_id: Uuid,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<review_repo::ReviewRow>, review_repo::ProductReviewStats), sqlx::Error>;
    async fn create(
        &self,
        user_id: Option<Uuid>,
        input: review_repo::CreateReview,
    ) -> Result<review_repo::ReviewRow, sqlx::Error>;
    async fn find_by_id(&self, id: Uuid) -> Result<Option<review_repo::ReviewRow>, sqlx::Error>;
    async fn approve(&self, id: Uuid) -> Result<review_repo::ReviewRow, sqlx::Error>;
    async fn vendor_rollup(&self, vendor_id: Uuid) -> Result<(i64, Decimal), sqlx::Error>;
    async fn list_vendor_reviews(
        &self,
        vendor_id: Uuid,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<review_repo::ReviewWithProduct>, sqlx::Error>;
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error>;
    async fn mark_verified_purchase(
        &self,
        review_id: Uuid,
        order_id: Uuid,
    ) -> Result<review_repo::ReviewRow, sqlx::Error>;
    async fn increment_helpful(&self, id: Uuid) -> Result<review_repo::ReviewRow, sqlx::Error>;
    /// Dedupe-aware helpful vote: inserts the voter ballot, increments the
    /// count only on a voter's first vote. Returns the review and whether
    /// this ballot was newly counted.
    async fn vote_helpful(
        &self,
        id: Uuid,
        voter_key: &str,
    ) -> Result<(review_repo::ReviewRow, bool), sqlx::Error>;
    async fn admin_respond(
        &self,
        id: Uuid,
        response: &str,
    ) -> Result<review_repo::ReviewRow, sqlx::Error>;
    async fn get_pending_reviews(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<review_repo::ReviewWithProduct>, i64), sqlx::Error>;
    async fn get_review_stats(&self) -> Result<review_repo::GlobalReviewStats, sqlx::Error>;
    async fn list_all(
        &self,
        filters: &review_repo::ReviewFilters,
    ) -> Result<(Vec<review_repo::ReviewWithProduct>, i64), sqlx::Error>;
    async fn find_product_id_by_slug(&self, slug: &str) -> Result<Option<Uuid>, sqlx::Error>;
    async fn get_order_for_review(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, String, Option<String>)>, sqlx::Error>;
    async fn get_order_variant_ids(&self, order_id: Uuid) -> Result<Vec<Uuid>, sqlx::Error>;
    async fn get_product_id_for_variant(&self, variant_id: Uuid) -> Result<Uuid, sqlx::Error>;
    async fn find_existing_review(
        &self,
        product_id: Uuid,
        order_id: Uuid,
        user_id: Uuid,
    ) -> Result<Option<Uuid>, sqlx::Error>;
}

// ── Blog ───────────────────────────────────────────────────────────

#[async_trait]
pub trait BlogPort: Send + Sync {
    async fn list(
        &self,
        page: i64,
        limit: i64,
        filter: &blog_repo::BlogPostFilter,
    ) -> Result<(Vec<blog_repo::BlogPostRow>, i64), sqlx::Error>;
    async fn find_by_id(&self, id: Uuid) -> Result<Option<blog_repo::BlogPostRow>, sqlx::Error>;
    async fn find_by_slug(&self, slug: &str)
    -> Result<Option<blog_repo::BlogPostRow>, sqlx::Error>;
    async fn create(
        &self,
        input: blog_repo::CreateBlogPost,
    ) -> Result<blog_repo::BlogPostRow, sqlx::Error>;
    async fn update(
        &self,
        id: Uuid,
        input: blog_repo::UpdateBlogPost,
    ) -> Result<blog_repo::BlogPostRow, sqlx::Error>;
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error>;
    async fn publish(&self, id: Uuid) -> Result<Option<blog_repo::BlogPostRow>, sqlx::Error>;
    async fn schedule(
        &self,
        id: Uuid,
        scheduled_for: DateTime<Utc>,
    ) -> Result<Option<blog_repo::BlogPostRow>, sqlx::Error>;
}

// ── Analytics ──────────────────────────────────────────────────────

#[async_trait]
pub trait AnalyticsPort: Send + Sync {
    async fn refresh_revenue_daily(&self) -> Result<(), sqlx::Error>;
    async fn refresh_sales_velocity(&self) -> Result<(), sqlx::Error>;
    async fn refresh_top_products(&self) -> Result<(), sqlx::Error>;
    async fn daily_revenue(
        &self,
        limit: i64,
    ) -> Result<Vec<(chrono::NaiveDate, i64, Decimal, Decimal)>, sqlx::Error>;
    async fn product_performance(
        &self,
    ) -> Result<Vec<(String, Option<String>, i64, i64, Decimal)>, sqlx::Error>;
    async fn conversion_funnel(&self) -> Result<(i64, i64, i64, i64), sqlx::Error>;
    async fn customer_metrics(
        &self,
    ) -> Result<(i64, i64, Option<Decimal>, Option<Decimal>), sqlx::Error>;
    async fn realtime_data(
        &self,
    ) -> Result<(Vec<(String, String, String, Decimal, DateTime<Utc>)>, i64), sqlx::Error>;
    async fn forecast_data(
        &self,
    ) -> Result<Vec<(String, String, String, Decimal, i64, Option<Decimal>)>, sqlx::Error>;
    async fn top_products(
        &self,
    ) -> Result<Vec<(String, Option<String>, i64, Decimal)>, sqlx::Error>;
    async fn orders_by_status(&self, exclude_test: bool)
    -> Result<Vec<(String, i64)>, sqlx::Error>;
    async fn current_month_status_breakdown(
        &self,
        exclude_test: bool,
    ) -> Result<Vec<(String, i64)>, sqlx::Error>;
    async fn get_realtime_metrics(
        &self,
        exclude_test: bool,
    ) -> Result<(i64, i64, i64, Decimal), sqlx::Error>;
    async fn get_revenue_chart_data(
        &self,
        period: &str,
    ) -> Result<Vec<(String, Decimal, i64, Decimal)>, sqlx::Error>;
    async fn get_conversion_funnel_enhanced(
        &self,
        days: i32,
    ) -> Result<(i64, i64, i64, i64, f64), sqlx::Error>;
    async fn refresh_materialized_views(&self) -> Result<(), sqlx::Error>;
    async fn generate_forecast(
        &self,
        product_variant_id: Uuid,
        days_ahead: i32,
    ) -> Result<Vec<(chrono::NaiveDate, Decimal, Decimal, Decimal)>, sqlx::Error>;
    async fn get_forecast_accuracy(
        &self,
        product_variant_id: Uuid,
    ) -> Result<(Decimal, Decimal), sqlx::Error>;
    async fn get_low_stock_forecasts(
        &self,
    ) -> Result<Vec<(Uuid, String, String, i64, Decimal, Option<Decimal>)>, sqlx::Error>;
    async fn summary(
        &self,
        exclude_test: bool,
        vendor_id: Option<uuid::Uuid>,
    ) -> Result<(i64, Decimal, i64, i64), sqlx::Error>;
}

// ── Shipping ───────────────────────────────────────────────────────

#[async_trait]
pub trait ShippingPort: Send + Sync {
    async fn create_shipment(
        &self,
        order_id: Uuid,
        carrier: &str,
        tracking_number: &str,
        tracking_url: &str,
    ) -> Result<shipping_repo::ShipmentRow, sqlx::Error>;
    async fn mark_order_shipped(&self, order_id: Uuid) -> Result<bool, sqlx::Error>;
    async fn find_order_contact_info(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(String, String, String, String, String)>, sqlx::Error>;
    async fn find_latest_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<shipping_repo::ShipmentRow>, sqlx::Error>;
}

// ── Refunds ────────────────────────────────────────────────────────

#[async_trait]
pub trait RefundPort: Send + Sync {
    /// Create a refund, capped against `captured`. `Ok(None)` = the cap
    /// refused it (under a lock, against the committed total — a caller
    /// cannot race itself past the cap).
    async fn create_capped(
        &self,
        order_id: Uuid,
        payment_id: Option<Uuid>,
        amount: Decimal,
        reason: &str,
        captured: Decimal,
    ) -> Result<Option<Uuid>, sqlx::Error>;
    async fn mark_processing(&self, id: Uuid) -> Result<(), sqlx::Error>;
    async fn count_all(&self) -> Result<i64, sqlx::Error>;
    async fn sum_completed_amount(&self) -> Result<Decimal, sqlx::Error>;
    async fn count_by_status(&self) -> Result<Vec<(String, i64)>, sqlx::Error>;
    async fn list_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Vec<refund_repo::RefundRow>, sqlx::Error>;
    /// Customer-initiated request, capped against `captured` like
    /// [`Self::create_capped`]. `Ok(None)` = refused by the cap.
    #[allow(clippy::too_many_arguments)]
    async fn request_refund_capped(
        &self,
        order_id: Uuid,
        payment_id: Option<Uuid>,
        amount: Decimal,
        reason_category: &str,
        reason: &str,
        customer_message: Option<&str>,
        captured: Decimal,
    ) -> Result<Option<refund_repo::RefundRow>, sqlx::Error>;
    async fn approve_refund(
        &self,
        id: Uuid,
        processed_by: Uuid,
        refund_method: &str,
        admin_notes: Option<&str>,
    ) -> Result<refund_repo::RefundRow, sqlx::Error>;
    async fn reject_refund(
        &self,
        id: Uuid,
        processed_by: Uuid,
        admin_notes: Option<&str>,
    ) -> Result<refund_repo::RefundRow, sqlx::Error>;
    async fn mark_return_received(
        &self,
        id: Uuid,
        tracking_number: Option<&str>,
    ) -> Result<refund_repo::RefundRow, sqlx::Error>;
    async fn process_refund(
        &self,
        id: Uuid,
        processed_by: Uuid,
    ) -> Result<refund_repo::RefundRow, sqlx::Error>;
    async fn find_by_id(&self, id: Uuid) -> Result<Option<refund_repo::RefundRow>, sqlx::Error>;
    async fn list_pending(&self) -> Result<Vec<refund_repo::RefundRow>, sqlx::Error>;
    async fn list_with_filters(
        &self,
        status: Option<&str>,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<refund_repo::RefundRow>, i64), sqlx::Error>;
    async fn sum_refundable_by_order(&self, order_id: Uuid) -> Result<Decimal, sqlx::Error>;
}

// ── Shipping claims ─────────────────────────────────────────────────

#[async_trait]
pub trait ClaimPort: Send + Sync {
    async fn list(
        &self,
        status: Option<&str>,
    ) -> Result<Vec<claim_repo::ShippingClaimRow>, sqlx::Error>;
    async fn list_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Vec<claim_repo::ShippingClaimRow>, sqlx::Error>;
    async fn find_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<claim_repo::ShippingClaimRow>, sqlx::Error>;
    #[allow(clippy::too_many_arguments)]
    async fn create(
        &self,
        order_id: Uuid,
        claim_type: &str,
        requested_remedy: Option<&str>,
        business_days_delayed: i32,
        delay_threshold_bd: i32,
        created_by: &str,
    ) -> Result<claim_repo::ShippingClaimRow, sqlx::Error>;
    async fn resolve(
        &self,
        id: Uuid,
        remedy: &str,
        resolution_note: Option<&str>,
        resolved_by: &str,
    ) -> Result<Option<claim_repo::ShippingClaimRow>, sqlx::Error>;
    async fn count_open_for_order(&self, order_id: Uuid) -> Result<i64, sqlx::Error>;
}

// ── Addresses ──────────────────────────────────────────────────────

#[async_trait]
pub trait AddressPort: Send + Sync {
    async fn list_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<address_repo::AddressRow>, sqlx::Error>;
    async fn clear_defaults(&self, user_id: Uuid) -> Result<(), sqlx::Error>;
    #[allow(clippy::too_many_arguments, clippy::similar_names)]
    async fn create(
        &self,
        user_id: Uuid,
        label: &str,
        line1: &str,
        line2: Option<&str>,
        city: &str,
        county: Option<&str>,
        postcode: &str,
        country: &str,
        is_default: bool,
    ) -> Result<Uuid, sqlx::Error>;
    #[allow(clippy::too_many_arguments, clippy::similar_names)]
    async fn update(
        &self,
        id: Uuid,
        user_id: Uuid,
        label: &str,
        line1: &str,
        line2: Option<&str>,
        city: &str,
        county: Option<&str>,
        postcode: &str,
        country: &str,
        is_default: bool,
    ) -> Result<bool, sqlx::Error>;
    async fn delete(&self, id: Uuid, user_id: Uuid) -> Result<bool, sqlx::Error>;
}

// ── Audit ──────────────────────────────────────────────────────────

#[async_trait]
pub trait AuditPort: Send + Sync {
    async fn list(
        &self,
        limit: i64,
        offset: i64,
        entity_type: Option<&str>,
        entity_id: Option<&str>,
    ) -> Result<Vec<audit_repo::AuditRow>, sqlx::Error>;
    async fn insert(
        &self,
        user_id: Option<Uuid>,
        action: &str,
        entity_type: &str,
        entity_id: Option<Uuid>,
        changes: Option<&serde_json::Value>,
    ) -> Result<(), sqlx::Error>;
    async fn delete_older_than_5_years(&self) -> Result<u64, sqlx::Error>;
}

// ── GDPR ───────────────────────────────────────────────────────────

#[async_trait]
pub trait GdprPort: Send + Sync {
    async fn list_orders_by_email(
        &self,
        email: &str,
    ) -> Result<Vec<gdpr_repo::OrderBasicRow>, sqlx::Error>;
    async fn list_order_history_by_email(
        &self,
        email: &str,
    ) -> Result<Vec<gdpr_repo::OrderBasicRow>, sqlx::Error>;
    async fn list_addresses_by_user_email(
        &self,
        email: &str,
    ) -> Result<Vec<gdpr_repo::AddressBasicRow>, sqlx::Error>;
    async fn anonymize_orders_by_email(
        &self,
        anonymized_email: &str,
        email: &str,
    ) -> Result<(), sqlx::Error>;
    async fn anonymize_addresses_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error>;
    async fn delete_refresh_tokens_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error>;
    async fn anonymize_audit_logs_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error>;
    async fn delete_auth_sessions_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error>;
    async fn delete_mfa_factors_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error>;
    async fn delete_login_attempts_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error>;
    async fn delete_identity_links_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error>;
    async fn pseudonymize_consent_receipts(
        &self,
        email: &str,
        hashed: &str,
    ) -> Result<(), sqlx::Error>;
    async fn record_gdpr_audit(
        &self,
        subject_hash: &str,
        operation: &str,
        actor: &str,
        details: serde_json::Value,
    ) -> Result<(), sqlx::Error>;
    async fn anonymize_notifications_by_email(
        &self,
        anonymized_email: &str,
        email: &str,
    ) -> Result<(), sqlx::Error>;
    async fn delete_old_notification_queue_entries(&self) -> Result<u64, sqlx::Error>;
    async fn list_sessions_by_user(&self, user_id: Uuid) -> Result<serde_json::Value, sqlx::Error>;
    async fn list_login_attempts_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<serde_json::Value, sqlx::Error>;
    async fn list_email_changes_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<serde_json::Value, sqlx::Error>;
    async fn list_credit_by_user(&self, user_id: Uuid) -> Result<serde_json::Value, sqlx::Error>;
    async fn list_reviews_by_user(&self, user_id: Uuid) -> Result<serde_json::Value, sqlx::Error>;
    async fn list_wishlist_by_user(&self, user_id: Uuid) -> Result<serde_json::Value, sqlx::Error>;
    async fn list_email_log_by_email(&self, email: &str) -> Result<serde_json::Value, sqlx::Error>;
    async fn anonymize_email_log_by_email(&self, email: &str) -> Result<u64, sqlx::Error>;
}

// ── FENA ───────────────────────────────────────────────────────────

#[async_trait]
pub trait FenaPort: Send + Sync {
    async fn find_by_id(&self, id: Uuid) -> Result<Option<fena_repo::FenaPaymentRow>, sqlx::Error>;
    async fn find_pending_payment_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal)>, sqlx::Error>;
    async fn create_payment(
        &self,
        order_id: Uuid,
        fena_payment_id: &str,
        amount: Decimal,
        checkout_url: &str,
    ) -> Result<Uuid, sqlx::Error>;
    async fn get_status_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<fena_repo::FenaStatusRow>, sqlx::Error>;
    async fn latest_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<fena_repo::FenaPaymentRow>, sqlx::Error>;
    async fn list_pending_for_reconciliation(
        &self,
        max_age_hours: i64,
    ) -> Result<Vec<fena_repo::FenaPaymentRow>, sqlx::Error>;
    async fn mark_abandoned(&self, payment_id: Uuid) -> Result<(), sqlx::Error>;
    async fn find_by_fena_payment_id(
        &self,
        fena_payment_id: &str,
    ) -> Result<Option<(Uuid, Uuid, String)>, sqlx::Error>;
    async fn update_payment_status(
        &self,
        payment_id: Uuid,
        status: &str,
        paid_at: Option<DateTime<Utc>>,
    ) -> Result<(), sqlx::Error>;
    async fn mark_order_paid(&self, order_id: Uuid) -> Result<(), sqlx::Error>;
    async fn get_order_email_details(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(String, String, String, Decimal, Decimal)>, sqlx::Error>;
}

// ── Purchase Orders (B2B) ──────────────────────────────────────────

#[async_trait]
pub trait PurchaseOrderPort: Send + Sync {
    async fn create(
        &self,
        input: po_repo::CreatePurchaseOrder,
    ) -> Result<po_repo::PurchaseOrderRow, sqlx::Error>;
    async fn find_by_id(&self, id: Uuid) -> Result<Option<po_repo::PurchaseOrderRow>, sqlx::Error>;
    async fn find_by_po_number(
        &self,
        po_number: &str,
    ) -> Result<Option<po_repo::PurchaseOrderRow>, sqlx::Error>;
    async fn list_by_status(
        &self,
        status: &str,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<po_repo::PurchaseOrderRow>, i64), sqlx::Error>;
    async fn list_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<po_repo::PurchaseOrderRow>, sqlx::Error>;
    async fn update_status(
        &self,
        id: Uuid,
        status: &str,
    ) -> Result<po_repo::PurchaseOrderRow, sqlx::Error>;
    async fn list_pending(&self) -> Result<Vec<po_repo::PurchaseOrderRow>, sqlx::Error>;
}

// ── Promo codes ────────────────────────────────────────────────────

#[async_trait]
pub trait PromoPort: Send + Sync {
    async fn create(
        &self,
        input: promo_repo::CreatePromoCode,
    ) -> Result<promo_repo::PromoCodeRow, sqlx::Error>;
    async fn find_by_code(
        &self,
        code: &str,
    ) -> Result<Option<promo_repo::PromoCodeRow>, sqlx::Error>;
    async fn find_by_id(&self, id: Uuid) -> Result<Option<promo_repo::PromoCodeRow>, sqlx::Error>;
    /// Find the recovery promo attached to an order by its code (see
    /// [`promo_repo::PromoRepo::find_attached_recovery_promo`]).
    async fn find_attached_recovery_promo(
        &self,
        order_id: Uuid,
        code: &str,
    ) -> Result<Option<promo_repo::PromoCodeRow>, sqlx::Error>;
    /// Find the recovery promo attached to an order, if any (see
    /// [`promo_repo::PromoRepo::find_recovery_promo_for_order`]).
    async fn find_recovery_promo_for_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<promo_repo::PromoCodeRow>, sqlx::Error>;
    async fn list_active(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<promo_repo::PromoCodeRow>, i64), sqlx::Error>;
    async fn list_all(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<promo_repo::PromoCodeRow>, i64), sqlx::Error>;
    async fn update(
        &self,
        id: Uuid,
        input: promo_repo::UpdatePromoCode,
    ) -> Result<promo_repo::PromoCodeRow, sqlx::Error>;
    async fn deactivate(&self, id: Uuid) -> Result<bool, sqlx::Error>;
    async fn record_usage(
        &self,
        promo_code_id: Uuid,
        order_id: Uuid,
        user_email: &str,
        discount_applied: Decimal,
    ) -> Result<(), sqlx::Error>;
    async fn count_uses(&self, promo_code_id: Uuid) -> Result<i64, sqlx::Error>;
    async fn count_uses_by_email(
        &self,
        promo_code_id: Uuid,
        email: &str,
    ) -> Result<i64, sqlx::Error>;
}

// ── Email log ──────────────────────────────────────────────────────

#[async_trait]
pub trait EmailLogPort: Send + Sync {
    async fn insert(
        &self,
        input: email_log_repo::InsertEmailLog,
    ) -> Result<email_log_repo::EmailLogRow, sqlx::Error>;
    async fn list(
        &self,
        filters: &email_log_repo::EmailLogFilters,
    ) -> Result<(Vec<email_log_repo::EmailLogRow>, i64), sqlx::Error>;
    async fn list_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Vec<email_log_repo::EmailLogRow>, sqlx::Error>;
    async fn find_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<email_log_repo::EmailLogRow>, sqlx::Error>;
    async fn set_html_body(&self, id: Uuid, html_body: &str) -> Result<(), sqlx::Error>;
    async fn update_delivery_status(
        &self,
        provider_id: &str,
        delivery_status: &str,
        bounce_reason: Option<&str>,
    ) -> Result<u64, sqlx::Error>;
    async fn recipient_for_provider_id(
        &self,
        provider_id: &str,
    ) -> Result<Option<String>, sqlx::Error>;
}

// ── Tax rates ──────────────────────────────────────────────────────

#[async_trait]
pub trait TaxPort: Send + Sync {
    async fn find_by_country(
        &self,
        country_code: &str,
        region: Option<&str>,
    ) -> Result<Option<tax_repo::TaxRateRow>, sqlx::Error>;
    async fn list_all(&self) -> Result<Vec<tax_repo::TaxRateRow>, sqlx::Error>;
    async fn upsert(
        &self,
        input: tax_repo::UpsertTaxRate,
    ) -> Result<tax_repo::TaxRateRow, sqlx::Error>;
}

// ── Wishlist ───────────────────────────────────────────────────────

#[async_trait]
pub trait WishlistPort: Send + Sync {
    async fn add(&self, user_id: Uuid, product_id: Uuid) -> Result<bool, sqlx::Error>;
    async fn remove(&self, user_id: Uuid, product_id: Uuid) -> Result<bool, sqlx::Error>;
    async fn list_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<wishlist_repo::WishlistItemRow>, sqlx::Error>;
    async fn contains(&self, user_id: Uuid, product_id: Uuid) -> Result<bool, sqlx::Error>;
    async fn count(&self, user_id: Uuid) -> Result<i64, sqlx::Error>;
    async fn clear(&self, user_id: Uuid) -> Result<u64, sqlx::Error>;
    async fn remove_by_product(&self, product_id: Uuid) -> Result<u64, sqlx::Error>;
}

// ── Notification preferences ───────────────────────────────────────

#[async_trait]
pub trait NotificationPrefsPort: Send + Sync {
    async fn get_or_create(
        &self,
        user_id: Uuid,
    ) -> Result<notification_prefs_repo::NotificationPrefsRow, sqlx::Error>;
    async fn update(
        &self,
        user_id: Uuid,
        input: notification_prefs_repo::UpdateNotificationPrefs,
    ) -> Result<notification_prefs_repo::NotificationPrefsRow, sqlx::Error>;
    async fn is_enabled(
        &self,
        user_id: Uuid,
        channel: notification_prefs_repo::NotificationChannel,
    ) -> Result<bool, sqlx::Error>;
}

// ── Feature flags ──────────────────────────────────────────────────

#[async_trait]
pub trait FeatureFlagPort: Send + Sync {
    async fn list_all(&self) -> Result<Vec<feature_flag_repo::FeatureOverrideRow>, sqlx::Error>;
    async fn find_by_key(
        &self,
        feature_key: &str,
    ) -> Result<Option<feature_flag_repo::FeatureOverrideRow>, sqlx::Error>;
    async fn upsert(
        &self,
        feature_key: &str,
        is_enabled: bool,
        updated_by: Uuid,
    ) -> Result<feature_flag_repo::FeatureOverrideRow, sqlx::Error>;
    async fn delete(&self, feature_key: &str) -> Result<bool, sqlx::Error>;
}

// ── Stripe payments ────────────────────────────────────────────────

#[async_trait]
pub trait StripePort: Send + Sync {
    async fn create(
        &self,
        input: stripe_repo::CreateStripePayment,
    ) -> Result<stripe_repo::StripePaymentRow, sqlx::Error>;
    async fn find_by_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<stripe_repo::StripePaymentRow>, sqlx::Error>;
    async fn find_by_intent_id(
        &self,
        payment_intent_id: &str,
    ) -> Result<Option<stripe_repo::StripePaymentRow>, sqlx::Error>;
    async fn mark_confirmed(
        &self,
        payment_intent_id: &str,
        payment_method_id: Option<&str>,
        card_brand: Option<&str>,
        card_last4: Option<&str>,
        receipt_url: Option<&str>,
        payment_method_type: Option<&str>,
    ) -> Result<bool, sqlx::Error>;
    /// The per-user daily aggregate cap query
    /// (FRAUD-POSTURE.md Tier 1 item 3): the count of allowance-funded
    /// payments for one order email in the current UTC day.
    async fn count_allowance_payments_for_email_today(
        &self,
        email: &str,
    ) -> Result<i64, sqlx::Error>;
}

// ── Fraud scores ───────────────────────────────────────────────────

#[async_trait]
pub trait FraudPort: Send + Sync {
    async fn create(
        &self,
        input: fraud_repo::CreateFraudScore,
    ) -> Result<fraud_repo::FraudScoreRow, sqlx::Error>;
    async fn find_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<fraud_repo::FraudScoreRow>, sqlx::Error>;
    async fn list_pending_reviews(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<fraud_repo::FraudScoreRow>, i64), sqlx::Error>;
    async fn resolve(
        &self,
        order_id: Uuid,
        reviewed_by: Uuid,
        decision: &str,
        notes: Option<&str>,
    ) -> Result<fraud_repo::FraudScoreRow, sqlx::Error>;
}

// ── Loyalty ────────────────────────────────────────────────────────

#[async_trait]
pub trait LoyaltyPort: Send + Sync {
    async fn get_or_create(
        &self,
        user_id: Uuid,
    ) -> Result<loyalty_repo::LoyaltyAccountRow, sqlx::Error>;
    async fn award_for_order(
        &self,
        user_id: Uuid,
        order_id: Uuid,
        points: i32,
    ) -> Result<loyalty_repo::LoyaltyTxRow, sqlx::Error>;
    async fn redeem(
        &self,
        user_id: Uuid,
        points: i32,
        order_id: Option<Uuid>,
    ) -> Result<loyalty_repo::LoyaltyTxRow, sqlx::Error>;
    async fn list_transactions(
        &self,
        user_id: Uuid,
        limit: i64,
    ) -> Result<Vec<loyalty_repo::LoyaltyTxRow>, sqlx::Error>;
    async fn expire_old_points(&self) -> Result<u64, sqlx::Error>;
    /// Rewards catalog (Wave F5).
    async fn list_rewards(&self) -> Result<Vec<loyalty_repo::RewardRow>, sqlx::Error>;
    async fn claim_reward(
        &self,
        user_id: Uuid,
        reward_id: Uuid,
    ) -> Result<loyalty_repo::VoucherRow, sqlx::Error>;
    async fn list_vouchers(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<loyalty_repo::VoucherRow>, sqlx::Error>;
    async fn find_active_voucher(
        &self,
        user_id: Uuid,
        code: &str,
    ) -> Result<Option<loyalty_repo::VoucherRow>, sqlx::Error>;
    async fn consume_voucher(
        &self,
        user_id: Uuid,
        code: &str,
        order_id: Uuid,
    ) -> Result<bool, sqlx::Error>;
}

// ── PayPal payments ────────────────────────────────────────────────

#[async_trait]
pub trait PayPalPort: Send + Sync {
    async fn create(
        &self,
        order_id: Uuid,
        paypal_order_id: &str,
        amount: i64,
        currency: &str,
    ) -> Result<paypal_repo::PayPalPaymentRow, sqlx::Error>;
    async fn find_by_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<paypal_repo::PayPalPaymentRow>, sqlx::Error>;
    async fn find_by_paypal_id(
        &self,
        paypal_order_id: &str,
    ) -> Result<Option<paypal_repo::PayPalPaymentRow>, sqlx::Error>;
    async fn mark_captured(
        &self,
        paypal_order_id: &str,
        capture_id: &str,
        payer_email: Option<&str>,
        payer_name: Option<&str>,
    ) -> Result<bool, sqlx::Error>;
}

// ── Tier pricing (bulk quantity breaks) ────────────────────────────

#[async_trait]
pub trait TierPricingPort: Send + Sync {
    async fn list_for_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<tier_pricing_repo::TierPricingRow>, sqlx::Error>;
    async fn find_best_tier(
        &self,
        product_id: Uuid,
        quantity: i32,
    ) -> Result<Option<tier_pricing_repo::TierPricingRow>, sqlx::Error>;
    async fn create(
        &self,
        input: tier_pricing_repo::CreateTierPricing,
    ) -> Result<tier_pricing_repo::TierPricingRow, sqlx::Error>;
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error>;
}

// ── Customer groups ────────────────────────────────────────────────

#[async_trait]
pub trait CustomerGroupPort: Send + Sync {
    async fn list_all(&self) -> Result<Vec<customer_group_repo::CustomerGroupRow>, sqlx::Error>;
    async fn create(
        &self,
        input: customer_group_repo::CreateGroup,
    ) -> Result<customer_group_repo::CustomerGroupRow, sqlx::Error>;
    async fn update(
        &self,
        id: Uuid,
        input: customer_group_repo::UpdateGroup,
    ) -> Result<customer_group_repo::CustomerGroupRow, sqlx::Error>;
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error>;
    async fn get_user_group(
        &self,
        user_id: Uuid,
    ) -> Result<Option<customer_group_repo::CustomerGroupRow>, sqlx::Error>;
    async fn assign_user(
        &self,
        user_id: Uuid,
        group_id: Uuid,
        assigned_by: Uuid,
    ) -> Result<(), sqlx::Error>;
    async fn unassign_user(&self, user_id: Uuid, group_id: Uuid) -> Result<bool, sqlx::Error>;
    async fn list_user_assignments(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<customer_group_repo::CustomerGroupRow>, sqlx::Error>;
}

// ── Wallid payments ────────────────────────────────────────────────

#[async_trait]
pub trait WallidPort: Send + Sync {
    async fn create(
        &self,
        order_id: Uuid,
        wallid_payment_id: Option<&str>,
        amount: i64,
        currency: &str,
        checkout_url: Option<&str>,
    ) -> Result<wallid_repo::WallidPaymentRow, sqlx::Error>;
    async fn find_by_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<wallid_repo::WallidPaymentRow>, sqlx::Error>;
    async fn list_pending_for_reconciliation(
        &self,
        max_age_hours: i64,
    ) -> Result<Vec<wallid_repo::WallidPaymentRow>, sqlx::Error>;
    async fn mark_abandoned(&self, wallid_payment_id: &str) -> Result<(), sqlx::Error>;
    async fn find_by_wallid_id(
        &self,
        wallid_payment_id: &str,
    ) -> Result<Option<wallid_repo::WallidPaymentRow>, sqlx::Error>;
    async fn mark_completed(
        &self,
        wallid_payment_id: &str,
        payer_name: Option<&str>,
    ) -> Result<bool, sqlx::Error>;
    async fn mark_failed(&self, wallid_payment_id: &str) -> Result<bool, sqlx::Error>;
}

// ── SEO redirects ─────────────────────────────────────────────────

#[async_trait]
pub trait SeoRedirectPort: Send + Sync {
    async fn lookup(
        &self,
        source_path: &str,
    ) -> Result<Option<seo_redirect_repo::SeoRedirectRow>, sqlx::Error>;
    async fn list(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<seo_redirect_repo::SeoRedirectRow>, i64), sqlx::Error>;
    /// Public feed of active redirects (source/target/status only).
    async fn list_active_public(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<seo_redirect_repo::SeoRedirectRow>, sqlx::Error>;
    async fn insert(
        &self,
        input: &seo_redirect_repo::CreateSeoRedirect,
    ) -> Result<seo_redirect_repo::SeoRedirectRow, sqlx::Error>;
    async fn update(
        &self,
        id: Uuid,
        input: &seo_redirect_repo::UpdateSeoRedirect,
    ) -> Result<seo_redirect_repo::SeoRedirectRow, sqlx::Error>;
    async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error>;
    async fn bulk_insert(
        &self,
        redirects: &[seo_redirect_repo::CreateSeoRedirect],
    ) -> Result<u64, sqlx::Error>;
}

// ── SEO backlinks ────────────────────────────────────────────────

#[async_trait]
pub trait SeoBacklinkPort: Send + Sync {
    async fn insert(
        &self,
        input: &seo_backlink_repo::CreateSeoBacklink,
    ) -> Result<seo_backlink_repo::SeoBacklinkRow, sqlx::Error>;
    async fn list(
        &self,
        limit: i64,
        offset: i64,
        filter: &seo_backlink_repo::BacklinkFilter,
    ) -> Result<(Vec<seo_backlink_repo::SeoBacklinkRow>, i64), sqlx::Error>;
    async fn update(
        &self,
        id: Uuid,
        input: &seo_backlink_repo::UpdateSeoBacklink,
    ) -> Result<seo_backlink_repo::SeoBacklinkRow, sqlx::Error>;
    async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error>;
    async fn stats(&self) -> Result<seo_backlink_repo::SeoBacklinkStats, sqlx::Error>;
}

// ── SEO internal links ───────────────────────────────────────────

#[async_trait]
pub trait SeoInternalLinkPort: Send + Sync {
    async fn get_for_source(
        &self,
        source_type: &str,
        source_slug: &str,
    ) -> Result<Vec<seo_internal_link_repo::SeoInternalLinkRow>, sqlx::Error>;
    async fn list(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<seo_internal_link_repo::SeoInternalLinkRow>, i64), sqlx::Error>;
    async fn insert(
        &self,
        input: &seo_internal_link_repo::CreateSeoInternalLink,
    ) -> Result<seo_internal_link_repo::SeoInternalLinkRow, sqlx::Error>;
    async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error>;
}

// ── SEO glossary ─────────────────────────────────────────────────

#[async_trait]
pub trait SeoGlossaryPort: Send + Sync {
    async fn get_by_slug(
        &self,
        slug: &str,
    ) -> Result<Option<seo_glossary_repo::SeoGlossaryRow>, sqlx::Error>;
    async fn list_published(
        &self,
        category: Option<&str>,
    ) -> Result<Vec<seo_glossary_repo::SeoGlossaryRow>, sqlx::Error>;
    async fn list_all(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<seo_glossary_repo::SeoGlossaryRow>, i64), sqlx::Error>;
    async fn insert(
        &self,
        input: &seo_glossary_repo::CreateSeoGlossary,
    ) -> Result<seo_glossary_repo::SeoGlossaryRow, sqlx::Error>;
    async fn update(
        &self,
        id: Uuid,
        input: &seo_glossary_repo::UpdateSeoGlossary,
    ) -> Result<seo_glossary_repo::SeoGlossaryRow, sqlx::Error>;
    async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error>;
}

// ── Customer Management ──────────────────────────────────────────

#[async_trait]
pub trait CustomerPort: Send + Sync {
    async fn list(
        &self,
        limit: i64,
        offset: i64,
        filter: &customer_repo::CustomerFilter,
    ) -> Result<(Vec<customer_repo::CustomerRow>, i64), sqlx::Error>;
    async fn get(&self, user_id: Uuid) -> Result<Option<customer_repo::CustomerRow>, sqlx::Error>;
    async fn get_orders(
        &self,
        user_id: Uuid,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<customer_repo::CustomerOrderSummary>, sqlx::Error>;
    async fn update_metadata(
        &self,
        user_id: Uuid,
        input: &customer_repo::UpdateCustomerMetadata,
    ) -> Result<customer_repo::CustomerMetadataRow, sqlx::Error>;
    async fn refresh_metadata(&self, email: &str) -> Result<(), sqlx::Error>;
}

#[async_trait]
pub trait StockAdjustmentPort: Send + Sync {
    async fn create(
        &self,
        input: &customer_repo::CreateStockAdjustment,
        adjusted_by: Option<Uuid>,
    ) -> Result<customer_repo::StockAdjustmentRow, sqlx::Error>;
    async fn list_by_variant(
        &self,
        variant_id: Uuid,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<customer_repo::StockAdjustmentRow>, sqlx::Error>;
    async fn list_all(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<customer_repo::StockAdjustmentRow>, i64), sqlx::Error>;
}

// ── Alerting ─────────────────────────────────────────────────────

#[async_trait]
pub trait AlertPort: Send + Sync {
    async fn list_rules(&self) -> Result<Vec<alert_repo::AlertRuleRow>, sqlx::Error>;
    async fn get_rule(&self, id: Uuid) -> Result<Option<alert_repo::AlertRuleRow>, sqlx::Error>;
    async fn create_rule(
        &self,
        input: &alert_repo::CreateAlertRule,
        created_by: Option<Uuid>,
    ) -> Result<alert_repo::AlertRuleRow, sqlx::Error>;
    async fn update_rule(
        &self,
        id: Uuid,
        input: &alert_repo::UpdateAlertRule,
    ) -> Result<alert_repo::AlertRuleRow, sqlx::Error>;
    async fn delete_rule(&self, id: Uuid) -> Result<(), sqlx::Error>;
    #[allow(
        clippy::too_many_arguments,
        reason = "signature mirrors alert_history columns 1:1"
    )]
    async fn log_trigger(
        &self,
        rule_id: Uuid,
        rule_name: &str,
        metric: &str,
        threshold: rust_decimal::Decimal,
        actual: rust_decimal::Decimal,
        channel: &str,
        status: &str,
    ) -> Result<alert_repo::AlertHistoryRow, sqlx::Error>;
    async fn list_history(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<alert_repo::AlertHistoryRow>, i64), sqlx::Error>;
    async fn get_enabled_rules_for_metric(
        &self,
        metric: &str,
    ) -> Result<Vec<alert_repo::AlertRuleRow>, sqlx::Error>;
}

// ── Workflow Automation ──────────────────────────────────────────

#[async_trait]
pub trait WorkflowPort: Send + Sync {
    async fn list_rules(&self) -> Result<Vec<workflow_repo::WorkflowRuleRow>, sqlx::Error>;
    async fn get_rule(
        &self,
        id: Uuid,
    ) -> Result<Option<workflow_repo::WorkflowRuleRow>, sqlx::Error>;
    async fn create_rule(
        &self,
        input: &workflow_repo::CreateWorkflowRule,
        created_by: Option<Uuid>,
    ) -> Result<workflow_repo::WorkflowRuleRow, sqlx::Error>;
    async fn update_rule(
        &self,
        id: Uuid,
        input: &workflow_repo::UpdateWorkflowRule,
    ) -> Result<workflow_repo::WorkflowRuleRow, sqlx::Error>;
    async fn delete_rule(&self, id: Uuid) -> Result<(), sqlx::Error>;
    #[allow(
        clippy::too_many_arguments,
        reason = "signature mirrors workflow_executions columns 1:1"
    )]
    async fn log_execution(
        &self,
        rule_id: Uuid,
        rule_name: &str,
        trigger_event: &str,
        entity_type: Option<&str>,
        entity_id: Option<Uuid>,
        executed: i32,
        failed: i32,
        status: &str,
        error: Option<&str>,
    ) -> Result<workflow_repo::WorkflowExecutionRow, sqlx::Error>;
    async fn list_executions(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<workflow_repo::WorkflowExecutionRow>, i64), sqlx::Error>;
    async fn get_enabled_for_trigger(
        &self,
        trigger_event: &str,
    ) -> Result<Vec<workflow_repo::WorkflowRuleRow>, sqlx::Error>;
}

// ── Activity Feed (Real-Time Collaboration) ──────────────────────

#[async_trait]
pub trait ActivityFeedPort: Send + Sync {
    async fn log(
        &self,
        input: &activity_feed_repo::CreateActivityEntry,
    ) -> Result<activity_feed_repo::ActivityFeedRow, sqlx::Error>;
    async fn list(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<activity_feed_repo::ActivityFeedRow>, i64), sqlx::Error>;
    async fn list_for_entity(
        &self,
        entity_type: &str,
        entity_id: Uuid,
        limit: i64,
    ) -> Result<Vec<activity_feed_repo::ActivityFeedRow>, sqlx::Error>;
    async fn recent(
        &self,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Vec<activity_feed_repo::ActivityFeedRow>, sqlx::Error>;
}

// ── API Key Management ──────────────────────────────────────────

#[async_trait]
pub trait ApiKeyPort: Send + Sync {
    async fn create(
        &self,
        input: &api_key_repo::CreateApiKey,
        user_id: Option<Uuid>,
    ) -> Result<(api_key_repo::ApiKeyRow, String), sqlx::Error>;
    async fn list(&self) -> Result<Vec<api_key_repo::ApiKeyRow>, sqlx::Error>;
    async fn revoke(&self, id: Uuid) -> Result<(), sqlx::Error>;
    async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error>;
    async fn usage_stats(
        &self,
        key_id: Uuid,
    ) -> Result<api_key_repo::ApiKeyUsageStats, sqlx::Error>;
    async fn log_usage(
        &self,
        key_id: Uuid,
        endpoint: &str,
        method: &str,
        status_code: i32,
        response_time_ms: Option<i32>,
    ) -> Result<(), sqlx::Error>;
}

// ── Checkout sessions (abandoned checkouts) ────────────────────────

#[async_trait]
pub trait CheckoutSessionPort: Send + Sync {
    #[allow(clippy::too_many_arguments)]
    async fn upsert(
        &self,
        email: &str,
        cart: &serde_json::Value,
        locale: &str,
        display_currency: &str,
        session_id: Uuid,
        visitor_id: Option<&str>,
        ip_address: Option<&str>,
        country: Option<&str>,
        city: Option<&str>,
        latitude: Option<f64>,
        longitude: Option<f64>,
        referrer: Option<&str>,
        utm_source: Option<&str>,
        utm_medium: Option<&str>,
        utm_campaign: Option<&str>,
        utm_term: Option<&str>,
        utm_content: Option<&str>,
    ) -> Result<checkout_session_repo::CheckoutSessionRow, sqlx::Error>;
    async fn list_abandoned(
        &self,
        filters: &checkout_session_repo::CheckoutSessionFilters,
    ) -> Result<(Vec<checkout_session_repo::CheckoutSessionRow>, i64), sqlx::Error>;
    async fn mark_converted(
        &self,
        email: &str,
        session_id: Uuid,
        order_id: Uuid,
    ) -> Result<u64, sqlx::Error>;
    async fn purge_expired(&self, older_than: DateTime<Utc>) -> Result<u64, sqlx::Error>;
    /// The live checkout session that converted into `order_id`, if any
    /// (the allowance admission site's order-side session binding).
    async fn find_by_converted_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<checkout_session_repo::CheckoutSessionRow>, sqlx::Error>;
}

// ── FX Rates ──────────────────────────────────────────────────────

#[async_trait]
pub trait FxRatesPort: Send + Sync {
    async fn find_today(
        &self,
        quote_currency: &str,
    ) -> Result<Option<fx_rates_repo::FxRateRow>, sqlx::Error>;
    async fn upsert(&self, row: &fx_rates_repo::NewFxRateRow<'_>) -> Result<(), sqlx::Error>;
    async fn list_today(&self) -> Result<Vec<fx_rates_repo::FxRateRow>, sqlx::Error>;
    async fn last_fetched(&self) -> Result<Option<DateTime<Utc>>, sqlx::Error>;
}

// ── Marketplace: delivery runs, vendors, rider profiles, menu ops ──

#[async_trait]
#[allow(clippy::too_many_arguments)]
pub trait DeliveryRunPort: Send + Sync {
    async fn create_run(
        &self,
        rider_profile_id: Uuid,
        vehicle_note: Option<&str>,
        stops: &[delivery_run_repo::NewStop],
    ) -> Result<
        (
            delivery_run_repo::DeliveryRun,
            Vec<delivery_run_repo::RunStop>,
        ),
        sqlx::Error,
    >;
    async fn get_run(
        &self,
        id: Uuid,
    ) -> Result<Option<delivery_run_repo::DeliveryRun>, sqlx::Error>;
    async fn runs_for_rider(
        &self,
        rider_profile_id: Uuid,
        active_only: bool,
    ) -> Result<Vec<delivery_run_repo::DeliveryRun>, sqlx::Error>;
    async fn active_runs(&self) -> Result<Vec<delivery_run_repo::DeliveryRun>, sqlx::Error>;
    async fn run_stops(&self, run_id: Uuid)
    -> Result<Vec<delivery_run_repo::RunStop>, sqlx::Error>;
    async fn get_stop(
        &self,
        stop_id: Uuid,
    ) -> Result<Option<delivery_run_repo::RunStop>, sqlx::Error>;
    async fn start_run(&self, run_id: Uuid, rider_profile_id: Uuid) -> Result<bool, sqlx::Error>;
    async fn collect_pickup(
        &self,
        stop_id: Uuid,
        rider_profile_id: Uuid,
    ) -> Result<bool, sqlx::Error>;
    async fn drop_order(
        &self,
        stop_id: Uuid,
        rider_profile_id: Uuid,
        code_hash: &str,
        code_expires_at: chrono::DateTime<chrono::Utc>,
        door_label: Option<&str>,
    ) -> Result<(bool, Option<Uuid>), sqlx::Error>;
    async fn maybe_advance_to_in_transit(&self, run_id: Uuid) -> Result<(), sqlx::Error>;
    /// Wave F8: reorder the run's pending stops to the given order.
    async fn reorder_pending_stops(
        &self,
        run_id: Uuid,
        ordered_ids: &[Uuid],
    ) -> Result<Vec<delivery_run_repo::RunStop>, sqlx::Error>;
    async fn complete_run(&self, run_id: Uuid, rider_profile_id: Uuid)
    -> Result<bool, sqlx::Error>;
    async fn stop_email_context(
        &self,
        stop_id: Uuid,
    ) -> Result<Option<(String, String, String, serde_json::Value, String)>, sqlx::Error>;
    async fn active_locker_sites(&self) -> Result<Vec<delivery_run_repo::LockerSite>, sqlx::Error>;
    async fn all_locker_sites(&self) -> Result<Vec<delivery_run_repo::LockerSite>, sqlx::Error>;
    async fn create_locker_site(
        &self,
        name: &str,
        slug: &str,
        address: Option<serde_json::Value>,
        lat: Option<f64>,
        lng: Option<f64>,
        hours: Option<serde_json::Value>,
        instructions: Option<&str>,
    ) -> Result<delivery_run_repo::LockerSite, sqlx::Error>;
    async fn available_orders(&self) -> Result<Vec<serde_json::Value>, sqlx::Error>;
}

#[async_trait]
pub trait VendorPort: Send + Sync {
    async fn list(
        &self,
        status: Option<&str>,
    ) -> Result<Vec<vendor_repo::VendorSummary>, sqlx::Error>;
    async fn list_paginated(
        &self,
        status: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<vendor_repo::VendorSummary>, i64), sqlx::Error>;
    async fn get(&self, id: Uuid) -> Result<Option<vendor_repo::VendorRow>, sqlx::Error>;
    async fn by_slug(&self, slug: &str) -> Result<Option<vendor_repo::VendorRow>, sqlx::Error>;
    async fn create(
        &self,
        body: &vendor_repo::CreateVendor,
    ) -> Result<vendor_repo::VendorRow, sqlx::Error>;
    async fn update(
        &self,
        id: Uuid,
        body: &vendor_repo::UpdateVendor,
    ) -> Result<vendor_repo::VendorRow, sqlx::Error>;
    async fn commission_context(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, rust_decimal::Decimal, rust_decimal::Decimal)>, sqlx::Error>;
}

#[async_trait]
pub trait RiderProfilePort: Send + Sync {
    async fn upsert(
        &self,
        user_id: Uuid,
        name: &str,
        phone: Option<&str>,
        vehicle_type: Option<&str>,
        zone_id: Option<Uuid>,
    ) -> Result<rider_repo::RiderProfile, sqlx::Error>;
    async fn get_by_user_id(
        &self,
        user_id: Uuid,
    ) -> Result<Option<rider_repo::RiderProfile>, sqlx::Error>;
    async fn get(&self, id: Uuid) -> Result<Option<rider_repo::RiderProfile>, sqlx::Error>;
    async fn list(&self) -> Result<Vec<rider_repo::RiderProfile>, sqlx::Error>;
    async fn set_active(&self, id: Uuid, active: bool) -> Result<u64, sqlx::Error>;
    async fn set_status(&self, id: Uuid, status: &str) -> Result<u64, sqlx::Error>;
}

#[async_trait]
pub trait MenuItemOpsPort: Send + Sync {
    async fn fetch_many(
        &self,
        variant_ids: &[Uuid],
    ) -> Result<Vec<menu_item_ops_repo::MenuItemOpsRow>, sqlx::Error>;
    async fn mark_sold_out(
        &self,
        variant_id: Uuid,
        until: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<(), sqlx::Error>;
    async fn revive(&self, variant_id: Uuid) -> Result<(), sqlx::Error>;
    async fn set_ops(
        &self,
        variant_id: Uuid,
        prep_minutes: i32,
        daypart_start: Option<chrono::NaiveTime>,
        daypart_end: Option<chrono::NaiveTime>,
        days: Vec<i32>,
    ) -> Result<(), sqlx::Error>;
}
