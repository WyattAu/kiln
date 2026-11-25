//! Adapter wrappers — thin delegating implementations of the port traits.
//!
//! Each adapter wraps a concrete `ecom_db` repository and forwards every method
//! call, so the HTTP layer can be coded against the trait while the brand
//! binary wires the real repository.

use crate::ports::{
    ActivityFeedPort, AddressPort, AlertPort, AnalyticsPort, AuditPort, BatchPort, BlogPort,
    CatalogPort, CheckoutSessionPort, ClaimPort, CustomerGroupPort, CustomerPort, DeliveryRunPort,
    EmailLogPort, FeatureFlagPort, FenaPort, FraudPort, FxRatesPort, GdprPort, LoyaltyPort,
    MenuItemOpsPort, NotificationPrefsPort, OrderPort, PayPalPort, PaymentPort, PromoPort,
    PurchaseOrderPort, RefundPort, ReviewPort, RiderProfilePort, SeoBacklinkPort, SeoGlossaryPort,
    SeoInternalLinkPort, SeoRedirectPort, ShippingPort, StockAdjustmentPort, StripePort,
    SubscriptionPort, TaxPort, TierPricingPort, UserPort, VendorPort, WallidPort, WishlistPort,
    WorkflowPort,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ecom_core::filter::ListBatchesFilter;
use ecom_core::order_status::OrderStatus;
use ecom_core::pagination::PaginationParams;
use ecom_db::repositories::product_repo::VariantRow;
use ecom_db::repositories::{
    ActivityFeedRepo, AddressRepo, AlertRepo, AnalyticsRepo, AuditRepo, BatchRepo, BlogRepo,
    CheckoutSessionRepo, ClaimRepo, CreateOrderInput, CustomerGroupRepo, CustomerRepo,
    EmailLogRepo, FeatureFlagRepo, FenaRepo, FraudRepo, FxRatesRepo, GdprRepo, LoyaltyRepo,
    NotificationPrefsRepo, OrderRepo, PayPalRepo, PaymentRepo, ProductRepo, PromoRepo,
    PurchaseOrderRepo, RefundRepo, ReviewRepo, SeoBacklinkRepo, SeoGlossaryRepo,
    SeoInternalLinkRepo, SeoRedirectRepo, ShippingRepo, StockAdjustmentRepo, StripeRepo,
    SubscriptionRepo, TaxRepo, TierPricingRepo, UserRepo, WallidRepo, WishlistRepo, WorkflowRepo,
    activity_feed_repo, address_repo, alert_repo, audit_repo, batch_repo, blog_repo,
    checkout_session_repo, claim_repo, customer_group_repo, customer_repo, delivery_run_repo,
    email_log_repo, feature_flag_repo, fena_repo, fraud_repo, fx_rates_repo, gdpr_repo,
    loyalty_repo, menu_item_ops_repo, notification_prefs_repo, order_repo, payment_repo,
    paypal_repo, po_repo, product_repo, promo_repo, refund_repo, review_repo, rider_repo,
    seo_backlink_repo, seo_glossary_repo, seo_internal_link_repo, seo_redirect_repo, shipping_repo,
    stripe_repo, subscription_repo, tax_repo, tier_pricing_repo, user_repo, vendor_repo,
    wallid_repo, wishlist_repo, workflow_repo,
};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;
// ── Product / catalog ──────────────────────────────────────────────

pub struct CatalogAdapter {
    repo: ProductRepo,
}

impl CatalogAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: ProductRepo::new(pool),
        }
    }
}

#[async_trait]
impl CatalogPort for CatalogAdapter {
    async fn list_active(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error> {
        self.repo.list_active(page, limit).await
    }
    async fn list_active_summary(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<product_repo::ProductListItem>, i64), sqlx::Error> {
        self.repo.list_active_summary(page, limit).await
    }
    async fn list_active_summary_filtered(
        &self,
        page: i64,
        limit: i64,
        vendor: Option<Uuid>,
    ) -> Result<(Vec<product_repo::ProductListItem>, i64), sqlx::Error> {
        self.repo
            .list_active_summary_filtered(page, limit, vendor)
            .await
    }
    async fn list_all(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error> {
        self.repo.list_all(page, limit).await
    }
    async fn search_all(
        &self,
        search: Option<&str>,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error> {
        self.repo.search_all(search, page, limit).await
    }
    async fn find_by_slug(
        &self,
        slug: &str,
    ) -> Result<Option<product_repo::ProductWithVariants>, sqlx::Error> {
        self.repo.find_by_slug(slug).await
    }
    async fn find_slug_redirect(&self, slug: &str) -> Result<Option<String>, sqlx::Error> {
        self.repo.find_slug_redirect(slug).await
    }
    async fn find_slug_owner(&self, slug: &str) -> Result<Option<Uuid>, sqlx::Error> {
        self.repo.find_slug_owner(slug).await
    }
    async fn search(
        &self,
        query: &str,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error> {
        self.repo.search(query, page, limit).await
    }
    async fn search_advanced(
        &self,
        params: &product_repo::AdvancedSearchParams<'_>,
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error> {
        self.repo.search_advanced(params).await
    }
    async fn create(
        &self,
        input: product_repo::CreateProduct,
    ) -> Result<product_repo::ProductRow, sqlx::Error> {
        self.repo.create(input).await
    }
    async fn update(
        &self,
        id: Uuid,
        input: product_repo::UpdateProduct,
    ) -> Result<product_repo::ProductRow, sqlx::Error> {
        self.repo.update(id, input).await
    }
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.delete(id).await
    }
    async fn search_fulltext(
        &self,
        query: &str,
        limit: i64,
    ) -> Result<Vec<product_repo::SearchResult>, sqlx::Error> {
        self.repo.search_fulltext(query, limit).await
    }
    async fn search_suggest(
        &self,
        query: &str,
        limit: i64,
    ) -> Result<Vec<product_repo::SearchSuggestion>, sqlx::Error> {
        self.repo.search_suggest(query, limit).await
    }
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
    ) -> Result<(Vec<product_repo::ProductRow>, i64), sqlx::Error> {
        self.repo
            .search_with_filters(
                query, category, min_price, max_price, sort_by, page, per_page,
            )
            .await
    }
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
    ) -> Result<(Vec<product_repo::ProductListItem>, i64), sqlx::Error> {
        self.repo
            .search_with_filters_summary(
                query, category, min_price, max_price, sort_by, page, per_page, vendor,
            )
            .await
    }
    async fn find_by_id(&self, id: Uuid) -> Result<Option<product_repo::ProductRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn exists(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.exists(id).await
    }
    async fn list_variants_by_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<product_repo::VariantRow>, sqlx::Error> {
        self.repo.list_variants_by_product(product_id).await
    }
    async fn list_variants_by_product_ids(
        &self,
        product_ids: &[Uuid],
    ) -> Result<Vec<product_repo::VariantRow>, sqlx::Error> {
        self.repo.list_variants_by_product_ids(product_ids).await
    }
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
    ) -> Result<product_repo::VariantRow, sqlx::Error> {
        self.repo
            .create_variant(
                product_id,
                name,
                sku,
                price,
                stock,
                mass,
                compare_at_price,
                image_url,
                is_vegetarian,
                is_vegan,
                is_halal,
                is_gluten_free,
            )
            .await
    }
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
    ) -> Result<product_repo::VariantRow, sqlx::Error> {
        self.repo
            .update_variant(
                id,
                name,
                sku,
                price,
                stock,
                is_active,
                mass,
                image_url,
                compare_at_price,
                is_vegetarian,
                is_vegan,
                is_halal,
                is_gluten_free,
                allergens,
            )
            .await
    }
    async fn delete_variant(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.delete_variant(id).await
    }
    async fn toggle_variant_active(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.toggle_variant_active(id).await
    }
    async fn recalculate_display_fields(&self, product_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.recalculate_display_fields(product_id).await
    }
    async fn get_variant_stock(&self, id: Uuid) -> Result<Option<i32>, sqlx::Error> {
        self.repo.get_variant_stock(id).await
    }
    async fn fetch_variants_active_by_ids(
        &self,
        ids: &[Uuid],
    ) -> Result<Vec<product_repo::VariantForOrder>, sqlx::Error> {
        self.repo.fetch_variants_active_by_ids(ids).await
    }
    async fn fetch_extras_for_products(
        &self,
        product_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid, String, Decimal)>, sqlx::Error> {
        self.repo.fetch_extras_for_products(product_ids).await
    }
    async fn fetch_modifier_groups_for_products(
        &self,
        product_ids: &[Uuid],
    ) -> Result<Vec<product_repo::ModifierGroupSummary>, sqlx::Error> {
        self.repo
            .fetch_modifier_groups_for_products(product_ids)
            .await
    }
    async fn attach_modifier_groups(
        &self,
        rows: &mut [product_repo::ProductListItem],
    ) -> Result<(), sqlx::Error> {
        self.repo.attach_modifier_groups(rows).await
    }
    async fn list_modifier_groups_for_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<product_repo::ModifierGroupSummary>, sqlx::Error> {
        self.repo.list_modifier_groups_for_product(product_id).await
    }
    async fn create_modifier_group(
        &self,
        product_id: Uuid,
        name: &str,
        required: bool,
        min_select: i32,
        max_select: i32,
        sort: i32,
    ) -> Result<Uuid, sqlx::Error> {
        self.repo
            .create_modifier_group(product_id, name, required, min_select, max_select, sort)
            .await
    }
    async fn update_modifier_group(
        &self,
        group_id: Uuid,
        update: &product_repo::ModifierGroupUpdate,
    ) -> Result<bool, sqlx::Error> {
        self.repo.update_modifier_group(group_id, update).await
    }
    async fn create_modifier_option(
        &self,
        group_id: Uuid,
        name: &str,
        price_delta: Decimal,
        sort: i32,
    ) -> Result<Uuid, sqlx::Error> {
        self.repo
            .create_modifier_option(group_id, name, price_delta, sort)
            .await
    }
    async fn update_modifier_option(
        &self,
        option_id: Uuid,
        name: &str,
        price_delta: Decimal,
        sort: i32,
        is_active: bool,
    ) -> Result<bool, sqlx::Error> {
        self.repo
            .update_modifier_option(option_id, name, price_delta, sort, is_active)
            .await
    }
    async fn deactivate_modifier_group(&self, group_id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.deactivate_modifier_group(group_id).await
    }
    async fn deactivate_modifier_option(&self, option_id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.deactivate_modifier_option(option_id).await
    }
    async fn list_extras_for_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<(Uuid, String, Decimal, i32, bool)>, sqlx::Error> {
        self.repo.list_extras_for_product(product_id).await
    }
    async fn create_extra(
        &self,
        product_id: Uuid,
        name: &str,
        price: Decimal,
        sort: i32,
    ) -> Result<Uuid, sqlx::Error> {
        self.repo.create_extra(product_id, name, price, sort).await
    }
    async fn deactivate_extra(&self, extra_id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.deactivate_extra(extra_id).await
    }

    async fn find_variant_by_sku(
        &self,
        sku: &str,
    ) -> Result<Option<product_repo::VariantForOrder>, sqlx::Error> {
        self.repo.find_variant_by_sku(sku).await
    }
    async fn fetch_variant_prices_by_ids(
        &self,
        ids: &[Uuid],
    ) -> Result<Vec<product_repo::VariantPriceCheck>, sqlx::Error> {
        self.repo.fetch_variant_prices_by_ids(ids).await
    }
    async fn get_images(&self, id: Uuid) -> Result<Option<serde_json::Value>, sqlx::Error> {
        self.repo.get_images(id).await
    }
    async fn update_images(
        &self,
        id: Uuid,
        images: &serde_json::Value,
    ) -> Result<bool, sqlx::Error> {
        self.repo.update_images(id, images).await
    }

    async fn clear_variant_image(
        &self,
        variant_id: Uuid,
    ) -> Result<Option<VariantRow>, sqlx::Error> {
        self.repo.clear_variant_image(variant_id).await
    }
    async fn update_rankings(
        &self,
        updates: &[product_repo::RankingUpdate],
    ) -> Result<(), sqlx::Error> {
        self.repo.update_rankings(updates).await
    }
    async fn set_rankings(&self, ranked_ids: &[Uuid]) -> Result<(), sqlx::Error> {
        self.repo.set_rankings(ranked_ids).await
    }
    async fn list_for_rankings(&self) -> Result<Vec<product_repo::RankingProductRow>, sqlx::Error> {
        self.repo.list_for_rankings().await
    }
    async fn list_popular(&self, limit: i64) -> Result<Vec<product_repo::ProductRow>, sqlx::Error> {
        self.repo.list_popular(limit).await
    }
    async fn list_low_stock(
        &self,
        threshold: i32,
    ) -> Result<Vec<product_repo::LowStockItem>, sqlx::Error> {
        self.repo.list_low_stock(threshold).await
    }
    async fn find_full_by_slug(
        &self,
        slug: &str,
    ) -> Result<Vec<product_repo::VariantBatchRow>, sqlx::Error> {
        self.repo.find_full_by_slug(slug).await
    }
    async fn get_related_variants(
        &self,
        variant_id: Uuid,
        limit: i64,
    ) -> Result<Vec<product_repo::ProductSummary>, sqlx::Error> {
        self.repo.get_related_variants(variant_id, limit).await
    }
    async fn get_popular_by_category(
        &self,
        category: &str,
        limit: i64,
    ) -> Result<Vec<product_repo::ProductSummary>, sqlx::Error> {
        self.repo.get_popular_by_category(category, limit).await
    }
    async fn refresh_co_purchase_view(&self) -> Result<(), sqlx::Error> {
        self.repo.refresh_co_purchase_view().await
    }
}

// ── Orders ─────────────────────────────────────────────────────────

pub struct OrderAdapter {
    repo: OrderRepo,
}

impl OrderAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: OrderRepo::new(pool),
        }
    }
}

#[async_trait]
impl OrderPort for OrderAdapter {
    async fn list(
        &self,
        filters: &order_repo::OrderFilters,
    ) -> Result<(Vec<order_repo::OrderRow>, i64), sqlx::Error> {
        self.repo.list(filters).await
    }
    async fn find_by_id(&self, id: Uuid) -> Result<Option<order_repo::OrderRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn get_items(
        &self,
        order_id: Uuid,
    ) -> Result<Vec<order_repo::OrderItemRow>, sqlx::Error> {
        self.repo.get_items(order_id).await
    }
    async fn update_status(
        &self,
        id: Uuid,
        status: &str,
    ) -> Result<order_repo::OrderRow, sqlx::Error> {
        self.repo.update_status(id, status).await
    }
    async fn update_status_checked(&self, id: Uuid, to: OrderStatus) -> Result<bool, sqlx::Error> {
        self.repo.update_status_checked(id, to).await
    }
    async fn mark_wire_payment_reported(
        &self,
        order_id: Uuid,
        reported_at: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        self.repo
            .mark_wire_payment_reported(order_id, reported_at)
            .await
    }
    async fn mark_shipping_email_sent(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.mark_shipping_email_sent(order_id).await
    }
    async fn mark_delivered_email_sent(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.mark_delivered_email_sent(order_id).await
    }
    async fn find_by_token(
        &self,
        token: Uuid,
    ) -> Result<Option<order_repo::OrderRow>, sqlx::Error> {
        self.repo.find_by_token(token).await
    }
    async fn list_by_user_id(
        &self,
        user_id: Uuid,
        page: u32,
        per_page: u32,
    ) -> Result<(Vec<order_repo::OrderRow>, i64), sqlx::Error> {
        self.repo.list_by_user_id(user_id, page, per_page).await
    }
    async fn find_by_user_id_and_order_number(
        &self,
        user_id: Uuid,
        order_number: &str,
    ) -> Result<Option<order_repo::OrderRow>, sqlx::Error> {
        self.repo
            .find_by_user_id_and_order_number(user_id, order_number)
            .await
    }
    async fn find_by_email_and_order_number(
        &self,
        email: &str,
        order_number: &str,
    ) -> Result<Option<order_repo::OrderRow>, sqlx::Error> {
        self.repo
            .find_by_email_and_order_number(email, order_number)
            .await
    }
    async fn list_by_email(&self, email: &str) -> Result<Vec<order_repo::OrderRow>, sqlx::Error> {
        self.repo.list_by_email(email).await
    }
    async fn export(
        &self,
        status: Option<&str>,
        from_date: Option<&str>,
        to_date: Option<&str>,
    ) -> Result<Vec<order_repo::OrderRow>, sqlx::Error> {
        self.repo.export(status, from_date, to_date).await
    }
    async fn cancel(&self, id: Uuid) -> Result<order_repo::OrderRow, sqlx::Error> {
        self.repo.cancel(id).await
    }
    async fn create_order_with_items(
        &self,
        input: &CreateOrderInput<'_>,
    ) -> Result<(Uuid, String, Uuid), sqlx::Error> {
        self.repo.create_order_with_items(input).await
    }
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
    > {
        self.repo.find_brief_by_payment_id(payment_id).await
    }
    async fn mark_paid_by_payment_id_if_pending(
        &self,
        payment_id: Uuid,
    ) -> Result<u64, sqlx::Error> {
        self.repo
            .mark_paid_by_payment_id_if_pending(payment_id)
            .await
    }
    async fn mark_paid_if_unpaid(
        &self,
        order_id: Uuid,
        provider: &str,
    ) -> Result<bool, sqlx::Error> {
        self.repo.mark_paid_if_unpaid(order_id, provider).await
    }
    async fn create_subscription_cycle_order(
        &self,
        order_number: &str,
        total: Decimal,
        secure_token: Uuid,
        user_id: Uuid,
    ) -> Result<Uuid, sqlx::Error> {
        self.repo
            .create_subscription_cycle_order(order_number, total, secure_token, user_id)
            .await
    }
    async fn create_subscription_cycle_order_item(
        &self,
        order_id: Uuid,
        quantity: i32,
        variant_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        self.repo
            .create_subscription_cycle_order_item(order_id, quantity, variant_id)
            .await
    }
    async fn find_order_number_by_id(&self, order_id: Uuid) -> Result<String, sqlx::Error> {
        self.repo.find_order_number_by_id(order_id).await
    }
    async fn find_locale_by_email(&self, email: &str) -> Result<Option<String>, sqlx::Error> {
        self.repo.find_locale_by_email(email).await
    }
    async fn find_abandoned_carts(
        &self,
        cutoff: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<order_repo::AbandonedCartCandidate>, sqlx::Error> {
        self.repo.find_abandoned_carts(cutoff, limit).await
    }
    async fn list_abandoned_carts(
        &self,
        cutoff: DateTime<Utc>,
        filters: &order_repo::AbandonedCartFilters,
    ) -> Result<(Vec<order_repo::AbandonedCartCandidate>, i64), sqlx::Error> {
        self.repo.list_abandoned_carts(cutoff, filters).await
    }
    async fn mark_abandoned_reminder_sent(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.mark_abandoned_reminder_sent(order_id).await
    }
    async fn get_abandoned_promo_id(&self, order_id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
        self.repo.get_abandoned_promo_id(order_id).await
    }
    async fn attach_abandoned_promo(
        &self,
        order_id: Uuid,
        promo_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        self.repo.attach_abandoned_promo(order_id, promo_id).await
    }
    async fn redeem_abandoned_promo(
        &self,
        order_id: Uuid,
        promo_id: Uuid,
        promo_code: &str,
        user_email: &str,
        discount_amount: Decimal,
        new_total: Decimal,
        new_display_total: Decimal,
    ) -> Result<order_repo::RecoveryRedeemOutcome, sqlx::Error> {
        self.repo
            .redeem_abandoned_promo(
                order_id,
                promo_id,
                promo_code,
                user_email,
                discount_amount,
                new_total,
                new_display_total,
            )
            .await
    }
    async fn anonymize_old_orders(&self) -> Result<u64, sqlx::Error> {
        self.repo.anonymize_old_orders().await
    }

    async fn link_guest_orders(&self, email: &str, user_id: Uuid) -> Result<u64, sqlx::Error> {
        self.repo.link_guest_orders(email, user_id).await
    }
    async fn paid_crypto_orders_without_cashback(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<(Uuid, String, Decimal)>, sqlx::Error> {
        self.repo.paid_crypto_orders_without_cashback(user_id).await
    }
}

// ── Users ──────────────────────────────────────────────────────────

pub struct UserAdapter {
    repo: UserRepo,
}

impl UserAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: UserRepo::new(pool),
        }
    }
}

#[async_trait]
impl UserPort for UserAdapter {
    async fn find_by_email(&self, email: &str) -> Result<Option<user_repo::UserRow>, sqlx::Error> {
        self.repo.find_by_email(email).await
    }
    async fn create(
        &self,
        email: &str,
        password_hash: &str,
        role: &str,
        first_name: &str,
        last_name: &str,
    ) -> Result<user_repo::UserRow, sqlx::Error> {
        self.repo
            .create(email, password_hash, role, first_name, last_name)
            .await
    }
    async fn update_last_login(&self, id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.update_last_login(id).await
    }
    async fn find_by_id(&self, id: Uuid) -> Result<Option<user_repo::UserRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn update_profile(
        &self,
        id: Uuid,
        first_name: &str,
        last_name: &str,
    ) -> Result<user_repo::UserRow, sqlx::Error> {
        self.repo.update_profile(id, first_name, last_name).await
    }
    async fn update_password(&self, id: Uuid, password_hash: &str) -> Result<(), sqlx::Error> {
        self.repo.update_password(id, password_hash).await
    }
    async fn update_email(&self, id: Uuid, new_email: &str) -> Result<(), sqlx::Error> {
        self.repo.update_email(id, new_email).await
    }
    async fn find_ids_by_email(&self, email: &str) -> Result<Vec<Uuid>, sqlx::Error> {
        self.repo.find_ids_by_email(email).await
    }
    async fn anonymize_by_email(
        &self,
        anonymized_email: &str,
        email: &str,
    ) -> Result<(), sqlx::Error> {
        self.repo.anonymize_by_email(anonymized_email, email).await
    }
    async fn create_vendor_staff(
        &self,
        email: &str,
        password_hash: &str,
        vendor_id: Uuid,
        first_name: &str,
        last_name: &str,
    ) -> Result<user_repo::UserRow, sqlx::Error> {
        self.repo
            .create_vendor_staff(email, password_hash, vendor_id, first_name, last_name)
            .await
    }
}

// ── Payments ───────────────────────────────────────────────────────

pub struct PaymentAdapter {
    repo: PaymentRepo,
}

impl PaymentAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: PaymentRepo::new(pool),
        }
    }
}

#[async_trait]
impl PaymentPort for PaymentAdapter {
    async fn find_pending_order_by_token(
        &self,
        token: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal)>, sqlx::Error> {
        self.repo.find_pending_order_by_token(token).await
    }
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
    ) -> Result<Uuid, sqlx::Error> {
        self.repo
            .insert_payment(
                order_id,
                coin,
                amount,
                wallet_address,
                payment_address,
                required_confirmations,
                expires_at,
                exchange_rate,
                network,
            )
            .await
    }
    async fn find_basic_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<payment_repo::PaymentBasic>, sqlx::Error> {
        self.repo.find_basic_by_id(id).await
    }
    async fn find_stream_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<payment_repo::PaymentBasic>, sqlx::Error> {
        self.repo.find_stream_by_id(id).await
    }
    async fn list_combined(
        &self,
        limit: i64,
        offset: i64,
        exclude_test: bool,
    ) -> Result<Vec<payment_repo::PaymentRow>, sqlx::Error> {
        self.repo.list_combined(limit, offset, exclude_test).await
    }
    async fn count_combined(&self, exclude_test: bool) -> Result<i64, sqlx::Error> {
        self.repo.count_combined(exclude_test).await
    }
    async fn list_pending_combined(&self) -> Result<Vec<payment_repo::PaymentRow>, sqlx::Error> {
        self.repo.list_pending_combined().await
    }
    async fn stats(&self) -> Result<payment_repo::PaymentStats, sqlx::Error> {
        self.repo.stats().await
    }
    async fn find_pending_for_polling(
        &self,
        limit: i64,
    ) -> Result<Vec<payment_repo::PendingPayment>, sqlx::Error> {
        self.repo.find_pending_for_polling(limit).await
    }
    async fn update_confirmation_status(
        &self,
        payment_id: Uuid,
        confirmations: i32,
        tx_hash: Option<&str>,
        status: &str,
    ) -> Result<(), sqlx::Error> {
        self.repo
            .update_confirmation_status(payment_id, confirmations, tx_hash, status)
            .await
    }
    async fn get_required_confirmations(&self, payment_id: Uuid) -> Result<i32, sqlx::Error> {
        self.repo.get_required_confirmations(payment_id).await
    }
    async fn find_payment_notification_info(
        &self,
        payment_id: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal, i32)>, sqlx::Error> {
        self.repo.find_payment_notification_info(payment_id).await
    }
    async fn find_latest_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal, i32)>, sqlx::Error> {
        self.repo.find_latest_by_order(order_id).await
    }
    async fn list_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Vec<payment_repo::PaymentDetailRow>, sqlx::Error> {
        self.repo.list_by_order(order_id).await
    }
    async fn expire_pending(&self) -> Result<u64, sqlx::Error> {
        self.repo.expire_pending().await
    }
}

// ── Subscriptions ──────────────────────────────────────────────────

pub struct SubscriptionAdapter {
    repo: SubscriptionRepo,
}

impl SubscriptionAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: SubscriptionRepo::new(pool),
        }
    }
}

#[async_trait]
impl SubscriptionPort for SubscriptionAdapter {
    async fn create(
        &self,
        user_id: Uuid,
        variant_id: Uuid,
        quantity: i32,
        cadence_days: i32,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error> {
        self.repo
            .create(user_id, variant_id, quantity, cadence_days)
            .await
    }
    async fn list(
        &self,
        filters: &subscription_repo::SubscriptionFilters,
    ) -> Result<(Vec<subscription_repo::SubscriptionRow>, i64), sqlx::Error> {
        self.repo.list(filters).await
    }
    async fn find_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<subscription_repo::SubscriptionRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn get_cycles(
        &self,
        subscription_id: Uuid,
    ) -> Result<Vec<subscription_repo::SubscriptionCycleRow>, sqlx::Error> {
        self.repo.get_cycles(subscription_id).await
    }
    async fn update_status(
        &self,
        id: Uuid,
        status: &str,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error> {
        self.repo.update_status(id, status).await
    }
    async fn pause(
        &self,
        id: Uuid,
        paused_until: DateTime<Utc>,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error> {
        self.repo.pause(id, paused_until).await
    }
    async fn cancel(&self, id: Uuid) -> Result<subscription_repo::SubscriptionRow, sqlx::Error> {
        self.repo.cancel(id).await
    }
    async fn set_mandate_id(&self, id: Uuid, mandate_id: String) -> Result<(), sqlx::Error> {
        self.repo.set_mandate_id(id, mandate_id).await
    }
    async fn clear_mandate_id(&self, mandate_id: &str) -> Result<u64, sqlx::Error> {
        self.repo.clear_mandate_id(mandate_id).await
    }
    async fn update_details(
        &self,
        id: Uuid,
        quantity: i32,
        cadence_days: i32,
        price_locked: Decimal,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error> {
        self.repo
            .update_details(id, quantity, cadence_days, price_locked)
            .await
    }
    async fn trigger_billing(&self, id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.trigger_billing(id).await
    }
    async fn list_by_user_id(
        &self,
        user_id: Uuid,
        page: u32,
        per_page: u32,
    ) -> Result<(Vec<subscription_repo::SubscriptionRow>, i64), sqlx::Error> {
        self.repo.list_by_user_id(user_id, page, per_page).await
    }
    async fn find_due_for_billing(
        &self,
        limit: i64,
    ) -> Result<Vec<subscription_repo::SubscriptionRow>, sqlx::Error> {
        self.repo.find_due_for_billing(limit).await
    }
    async fn find_past_due(
        &self,
        limit: i64,
    ) -> Result<Vec<subscription_repo::SubscriptionRow>, sqlx::Error> {
        self.repo.find_past_due(limit).await
    }
    async fn find_resumable(
        &self,
        limit: i64,
    ) -> Result<Vec<subscription_repo::SubscriptionRow>, sqlx::Error> {
        self.repo.find_resumable(limit).await
    }
    async fn create_cycle(
        &self,
        subscription_id: Uuid,
        cycle_number: i32,
    ) -> Result<subscription_repo::SubscriptionCycleRow, sqlx::Error> {
        self.repo.create_cycle(subscription_id, cycle_number).await
    }
    async fn next_cycle_number(&self, subscription_id: Uuid) -> Result<i32, sqlx::Error> {
        self.repo.next_cycle_number(subscription_id).await
    }
    async fn mark_cycle_paid(
        &self,
        cycle_id: Uuid,
        order_id: Uuid,
    ) -> Result<subscription_repo::SubscriptionCycleRow, sqlx::Error> {
        self.repo.mark_cycle_paid(cycle_id, order_id).await
    }
    async fn mark_cycle_failed(
        &self,
        cycle_id: Uuid,
    ) -> Result<subscription_repo::SubscriptionCycleRow, sqlx::Error> {
        self.repo.mark_cycle_failed(cycle_id).await
    }
    async fn advance_next_cycle(
        &self,
        id: Uuid,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error> {
        self.repo.advance_next_cycle(id).await
    }
    async fn mark_past_due(
        &self,
        id: Uuid,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error> {
        self.repo.mark_past_due(id).await
    }
    async fn mark_expired(
        &self,
        id: Uuid,
    ) -> Result<subscription_repo::SubscriptionRow, sqlx::Error> {
        self.repo.mark_expired(id).await
    }
    async fn resume(&self, id: Uuid) -> Result<subscription_repo::SubscriptionRow, sqlx::Error> {
        self.repo.resume(id).await
    }
    async fn variant_exists_and_active(&self, variant_id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.variant_exists_and_active(variant_id).await
    }
    async fn has_active_subscription(
        &self,
        user_id: Uuid,
        variant_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        self.repo.has_active_subscription(user_id, variant_id).await
    }
    async fn get_subscription_product_info(
        &self,
        subscription_id: Uuid,
    ) -> Result<Option<(String, String)>, sqlx::Error> {
        self.repo
            .get_subscription_product_info(subscription_id)
            .await
    }
    async fn find_pending_payment_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<subscription_repo::PendingOrderPayment>, sqlx::Error> {
        self.repo.find_pending_payment_order(order_id).await
    }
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
    ) -> Result<Uuid, sqlx::Error> {
        self.repo
            .insert_gocardless_payment(
                order_id,
                gocardless_payment_id,
                mandate_id,
                redirect_flow_id,
                amount,
                status,
                charge_date,
            )
            .await
    }
    async fn insert_gocardless_payment_ibp(
        &self,
        order_id: Uuid,
        gocardless_payment_id: &str,
        mandate_id: &str,
        amount: Decimal,
        status: &str,
    ) -> Result<Uuid, sqlx::Error> {
        self.repo
            .insert_gocardless_payment_ibp(
                order_id,
                gocardless_payment_id,
                mandate_id,
                amount,
                status,
            )
            .await
    }
    async fn find_subscription_id_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        self.repo.find_subscription_id_by_order(order_id).await
    }
    async fn get_payment_status(
        &self,
        order_id: Uuid,
    ) -> Result<Option<subscription_repo::GoCardlessPaymentStatus>, sqlx::Error> {
        self.repo.get_payment_status(order_id).await
    }
    async fn mark_payment_confirmed(&self, gocardless_payment_id: &str) -> Result<(), sqlx::Error> {
        self.repo
            .mark_payment_confirmed(gocardless_payment_id)
            .await
    }
    async fn mark_payment_failed(&self, gocardless_payment_id: &str) -> Result<(), sqlx::Error> {
        self.repo.mark_payment_failed(gocardless_payment_id).await
    }
    async fn mark_payment_submitted(&self, gocardless_payment_id: &str) -> Result<(), sqlx::Error> {
        self.repo
            .mark_payment_submitted(gocardless_payment_id)
            .await
    }
    async fn mark_order_paid_by_payment(
        &self,
        gocardless_payment_id: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        self.repo
            .mark_order_paid_by_payment(gocardless_payment_id)
            .await
    }
    async fn get_order_id_by_payment(
        &self,
        gocardless_payment_id: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        self.repo
            .get_order_id_by_payment(gocardless_payment_id)
            .await
    }
    async fn get_order_email_info(
        &self,
        order_id: Uuid,
    ) -> Result<Option<subscription_repo::OrderEmailInfo>, sqlx::Error> {
        self.repo.get_order_email_info(order_id).await
    }
    async fn find_invoice_email_info(
        &self,
        order_id: Uuid,
        subscription_id: Uuid,
    ) -> Result<Option<(String, String, String, String, i32, String, String, String)>, sqlx::Error>
    {
        self.repo
            .find_invoice_email_info(order_id, subscription_id)
            .await
    }
    async fn insert_gocardless_mandate_payment(
        &self,
        order_id: Uuid,
        gocardless_payment_id: &str,
        mandate_id: &str,
        amount: Decimal,
        status: &str,
        charge_date: chrono::NaiveDate,
    ) -> Result<(), sqlx::Error> {
        self.repo
            .insert_gocardless_mandate_payment(
                order_id,
                gocardless_payment_id,
                mandate_id,
                amount,
                status,
                charge_date,
            )
            .await
    }
}

// ── Batches ────────────────────────────────────────────────────────

pub struct BatchAdapter {
    repo: BatchRepo,
}

impl BatchAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: BatchRepo::new(pool),
        }
    }
}

#[async_trait]
impl BatchPort for BatchAdapter {
    async fn list(
        &self,
        filter: &ListBatchesFilter,
        pag: &PaginationParams,
        include_deleted: bool,
    ) -> Result<(Vec<batch_repo::BatchRow>, i64), sqlx::Error> {
        self.repo.list(filter, pag, include_deleted).await
    }
    async fn find_by_id(
        &self,
        id: Uuid,
        include_deleted: bool,
    ) -> Result<Option<batch_repo::BatchRow>, sqlx::Error> {
        self.repo.find_by_id(id, include_deleted).await
    }
    async fn list_expiring(&self, days: i32) -> Result<Vec<batch_repo::BatchRow>, sqlx::Error> {
        self.repo.list_expiring(days).await
    }
    async fn create(
        &self,
        input: batch_repo::CreateBatch,
    ) -> Result<batch_repo::BatchRow, sqlx::Error> {
        self.repo.create(input).await
    }
    async fn update(
        &self,
        id: Uuid,
        input: batch_repo::UpdateBatch,
    ) -> Result<batch_repo::BatchRow, sqlx::Error> {
        self.repo.update(id, input).await
    }
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.delete(id).await
    }
    async fn get_variant_stock(
        &self,
        variant_id: Uuid,
    ) -> Result<Vec<batch_repo::BatchVariantStockRow>, sqlx::Error> {
        self.repo.get_variant_stock(variant_id).await
    }
    async fn get_batch_with_certificates(
        &self,
        batch_id: Uuid,
        include_deleted: bool,
    ) -> Result<Option<batch_repo::BatchRow>, sqlx::Error> {
        self.repo
            .get_batch_with_certificates(batch_id, include_deleted)
            .await
    }
    async fn update_batch_status_with_history(
        &self,
        batch_id: Uuid,
        new_status: &str,
        user_id: &str,
    ) -> Result<batch_repo::BatchRow, sqlx::Error> {
        self.repo
            .update_batch_status_with_history(batch_id, new_status, user_id)
            .await
    }
    async fn get_latest_coa_for_variant(
        &self,
        variant_id: Uuid,
    ) -> Result<Option<batch_repo::CoaUrls>, sqlx::Error> {
        self.repo.get_latest_coa_for_variant(variant_id).await
    }
    async fn recalculate_variant_stock(&self) -> Result<u64, sqlx::Error> {
        self.repo.recalculate_variant_stock().await
    }
    async fn list_by_product_variant(
        &self,
        product_variant_id: Uuid,
    ) -> Result<Vec<batch_repo::BatchRow>, sqlx::Error> {
        self.repo.list_by_product_variant(product_variant_id).await
    }
    async fn list_critical_expiry(&self) -> Result<Vec<batch_repo::BatchRow>, sqlx::Error> {
        self.repo.list_critical_expiry().await
    }
    async fn list_warning_expiry(&self) -> Result<Vec<batch_repo::BatchRow>, sqlx::Error> {
        self.repo.list_warning_expiry().await
    }
    async fn list_info_expiry(&self) -> Result<Vec<batch_repo::BatchRow>, sqlx::Error> {
        self.repo.list_info_expiry().await
    }
    async fn update_coa_document(&self, batch_id: Uuid, url: &str) -> Result<(), sqlx::Error> {
        self.repo.update_coa_document(batch_id, url).await
    }
    async fn get_coa_document(
        &self,
        batch_id: Uuid,
    ) -> Result<Option<Option<String>>, sqlx::Error> {
        self.repo.get_coa_document(batch_id).await
    }
    async fn list_expiring_alerts(
        &self,
        days: i32,
    ) -> Result<Vec<batch_repo::ExpiringBatchAlert>, sqlx::Error> {
        self.repo.list_expiring_alerts(days).await
    }
    async fn update_coa_field(
        &self,
        id: Uuid,
        column: &str,
        url: &str,
    ) -> Result<batch_repo::BatchRow, sqlx::Error> {
        self.repo.update_coa_field(id, column, url).await
    }
    async fn get_expiring_batches_with_alerts(
        &self,
        days_until_expiry: i32,
    ) -> Result<Vec<batch_repo::ExpiringBatchWithAlert>, sqlx::Error> {
        self.repo
            .get_expiring_batches_with_alerts(days_until_expiry)
            .await
    }
    async fn find_by_batch_number(
        &self,
        batch_number: &str,
    ) -> Result<Option<batch_repo::BatchLookupRow>, sqlx::Error> {
        self.repo.find_by_batch_number(batch_number).await
    }
    async fn append_status_history(
        &self,
        batch_id: Uuid,
        status: &str,
        user_id: &str,
    ) -> Result<(), sqlx::Error> {
        self.repo
            .append_status_history(batch_id, status, user_id)
            .await
    }
    async fn count_by_status(&self) -> Result<Vec<batch_repo::BatchStatusCount>, sqlx::Error> {
        self.repo.count_by_status().await
    }
    async fn summary(&self) -> Result<batch_repo::BatchSummary, sqlx::Error> {
        self.repo.summary().await
    }
}

// ── Reviews ────────────────────────────────────────────────────────

pub struct ReviewAdapter {
    repo: ReviewRepo,
}

impl ReviewAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: ReviewRepo::new(pool),
        }
    }
}

#[async_trait]
impl ReviewPort for ReviewAdapter {
    async fn list_approved(
        &self,
        product_id: Uuid,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<review_repo::ReviewRow>, i64, Decimal), sqlx::Error> {
        self.repo.list_approved(product_id, page, limit).await
    }
    async fn get_product_reviews_with_stats(
        &self,
        product_id: Uuid,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<review_repo::ReviewRow>, review_repo::ProductReviewStats), sqlx::Error> {
        self.repo
            .get_product_reviews_with_stats(product_id, page, limit)
            .await
    }
    async fn create(
        &self,
        user_id: Option<Uuid>,
        input: review_repo::CreateReview,
    ) -> Result<review_repo::ReviewRow, sqlx::Error> {
        self.repo.create(user_id, input).await
    }
    async fn find_by_id(&self, id: Uuid) -> Result<Option<review_repo::ReviewRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn approve(&self, id: Uuid) -> Result<review_repo::ReviewRow, sqlx::Error> {
        self.repo.approve(id).await
    }
    async fn vendor_rollup(&self, vendor_id: Uuid) -> Result<(i64, Decimal), sqlx::Error> {
        self.repo.vendor_rollup(vendor_id).await
    }
    async fn list_vendor_reviews(
        &self,
        vendor_id: Uuid,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<review_repo::ReviewWithProduct>, sqlx::Error> {
        self.repo
            .list_vendor_reviews(vendor_id, limit, offset)
            .await
    }
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.delete(id).await
    }
    async fn mark_verified_purchase(
        &self,
        review_id: Uuid,
        order_id: Uuid,
    ) -> Result<review_repo::ReviewRow, sqlx::Error> {
        self.repo.mark_verified_purchase(review_id, order_id).await
    }
    async fn increment_helpful(&self, id: Uuid) -> Result<review_repo::ReviewRow, sqlx::Error> {
        self.repo.increment_helpful(id).await
    }
    async fn vote_helpful(
        &self,
        id: Uuid,
        voter_key: &str,
    ) -> Result<(review_repo::ReviewRow, bool), sqlx::Error> {
        self.repo.vote_helpful(id, voter_key).await
    }
    async fn admin_respond(
        &self,
        id: Uuid,
        response: &str,
    ) -> Result<review_repo::ReviewRow, sqlx::Error> {
        self.repo.admin_respond(id, response).await
    }
    async fn get_pending_reviews(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<review_repo::ReviewWithProduct>, i64), sqlx::Error> {
        self.repo.get_pending_reviews(page, limit).await
    }
    async fn get_review_stats(&self) -> Result<review_repo::GlobalReviewStats, sqlx::Error> {
        self.repo.get_review_stats().await
    }
    async fn list_all(
        &self,
        filters: &review_repo::ReviewFilters,
    ) -> Result<(Vec<review_repo::ReviewWithProduct>, i64), sqlx::Error> {
        self.repo.list_all(filters).await
    }
    async fn find_product_id_by_slug(&self, slug: &str) -> Result<Option<Uuid>, sqlx::Error> {
        self.repo.find_product_id_by_slug(slug).await
    }
    async fn get_order_for_review(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, String, Option<String>)>, sqlx::Error> {
        self.repo.get_order_for_review(order_id).await
    }
    async fn get_order_variant_ids(&self, order_id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
        self.repo.get_order_variant_ids(order_id).await
    }
    async fn get_product_id_for_variant(&self, variant_id: Uuid) -> Result<Uuid, sqlx::Error> {
        self.repo.get_product_id_for_variant(variant_id).await
    }
    async fn find_existing_review(
        &self,
        product_id: Uuid,
        order_id: Uuid,
        user_id: Uuid,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        self.repo
            .find_existing_review(product_id, order_id, user_id)
            .await
    }
}

// ── Blog ───────────────────────────────────────────────────────────

pub struct BlogAdapter {
    repo: BlogRepo,
}

impl BlogAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: BlogRepo::new(pool),
        }
    }
}

#[async_trait]
impl BlogPort for BlogAdapter {
    async fn list(
        &self,
        page: i64,
        limit: i64,
        filter: &blog_repo::BlogPostFilter,
    ) -> Result<(Vec<blog_repo::BlogPostRow>, i64), sqlx::Error> {
        self.repo.list(page, limit, filter).await
    }
    async fn find_by_id(&self, id: Uuid) -> Result<Option<blog_repo::BlogPostRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn find_by_slug(
        &self,
        slug: &str,
    ) -> Result<Option<blog_repo::BlogPostRow>, sqlx::Error> {
        self.repo.find_by_slug(slug).await
    }
    async fn create(
        &self,
        input: blog_repo::CreateBlogPost,
    ) -> Result<blog_repo::BlogPostRow, sqlx::Error> {
        self.repo.create(input).await
    }
    async fn update(
        &self,
        id: Uuid,
        input: blog_repo::UpdateBlogPost,
    ) -> Result<blog_repo::BlogPostRow, sqlx::Error> {
        self.repo.update(id, input).await
    }
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.delete(id).await
    }
    async fn publish(&self, id: Uuid) -> Result<Option<blog_repo::BlogPostRow>, sqlx::Error> {
        self.repo.publish(id).await
    }
    async fn schedule(
        &self,
        id: Uuid,
        scheduled_for: DateTime<Utc>,
    ) -> Result<Option<blog_repo::BlogPostRow>, sqlx::Error> {
        self.repo.schedule(id, scheduled_for).await
    }
}

// ── Analytics ──────────────────────────────────────────────────────

pub struct AnalyticsAdapter {
    repo: AnalyticsRepo,
}

impl AnalyticsAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: AnalyticsRepo::new(pool),
        }
    }
}

#[async_trait]
impl AnalyticsPort for AnalyticsAdapter {
    async fn refresh_revenue_daily(&self) -> Result<(), sqlx::Error> {
        self.repo.refresh_revenue_daily().await
    }
    async fn refresh_sales_velocity(&self) -> Result<(), sqlx::Error> {
        self.repo.refresh_sales_velocity().await
    }
    async fn refresh_top_products(&self) -> Result<(), sqlx::Error> {
        self.repo.refresh_top_products().await
    }
    async fn daily_revenue(
        &self,
        limit: i64,
    ) -> Result<Vec<(chrono::NaiveDate, i64, Decimal, Decimal)>, sqlx::Error> {
        self.repo.daily_revenue(limit).await
    }
    async fn product_performance(
        &self,
    ) -> Result<Vec<(String, Option<String>, i64, i64, Decimal)>, sqlx::Error> {
        self.repo.product_performance().await
    }
    async fn conversion_funnel(&self) -> Result<(i64, i64, i64, i64), sqlx::Error> {
        self.repo.conversion_funnel().await
    }
    async fn customer_metrics(
        &self,
    ) -> Result<(i64, i64, Option<Decimal>, Option<Decimal>), sqlx::Error> {
        self.repo.customer_metrics().await
    }
    async fn realtime_data(
        &self,
    ) -> Result<(Vec<(String, String, String, Decimal, DateTime<Utc>)>, i64), sqlx::Error> {
        self.repo.realtime_data().await
    }
    async fn forecast_data(
        &self,
    ) -> Result<Vec<(String, String, String, Decimal, i64, Option<Decimal>)>, sqlx::Error> {
        self.repo.forecast_data().await
    }
    async fn top_products(
        &self,
    ) -> Result<Vec<(String, Option<String>, i64, Decimal)>, sqlx::Error> {
        self.repo.top_products().await
    }
    async fn orders_by_status(
        &self,
        exclude_test: bool,
    ) -> Result<Vec<(String, i64)>, sqlx::Error> {
        self.repo.orders_by_status(exclude_test).await
    }
    async fn current_month_status_breakdown(
        &self,
        exclude_test: bool,
    ) -> Result<Vec<(String, i64)>, sqlx::Error> {
        self.repo.current_month_status_breakdown(exclude_test).await
    }
    async fn get_realtime_metrics(
        &self,
        exclude_test: bool,
    ) -> Result<(i64, i64, i64, Decimal), sqlx::Error> {
        self.repo.get_realtime_metrics(exclude_test).await
    }
    async fn get_revenue_chart_data(
        &self,
        period: &str,
    ) -> Result<Vec<(String, Decimal, i64, Decimal)>, sqlx::Error> {
        self.repo.get_revenue_chart_data(period).await
    }
    async fn get_conversion_funnel_enhanced(
        &self,
        days: i32,
    ) -> Result<(i64, i64, i64, i64, f64), sqlx::Error> {
        self.repo.get_conversion_funnel_enhanced(days).await
    }
    async fn refresh_materialized_views(&self) -> Result<(), sqlx::Error> {
        self.repo.refresh_materialized_views().await
    }
    async fn generate_forecast(
        &self,
        product_variant_id: Uuid,
        days_ahead: i32,
    ) -> Result<Vec<(chrono::NaiveDate, Decimal, Decimal, Decimal)>, sqlx::Error> {
        self.repo
            .generate_forecast(product_variant_id, days_ahead)
            .await
    }
    async fn get_forecast_accuracy(
        &self,
        product_variant_id: Uuid,
    ) -> Result<(Decimal, Decimal), sqlx::Error> {
        self.repo.get_forecast_accuracy(product_variant_id).await
    }
    async fn get_low_stock_forecasts(
        &self,
    ) -> Result<Vec<(Uuid, String, String, i64, Decimal, Option<Decimal>)>, sqlx::Error> {
        self.repo.get_low_stock_forecasts().await
    }
    async fn summary(
        &self,
        exclude_test: bool,
        vendor_id: Option<uuid::Uuid>,
    ) -> Result<(i64, Decimal, i64, i64), sqlx::Error> {
        self.repo.summary(exclude_test, vendor_id).await
    }
}

// ── Shipping ───────────────────────────────────────────────────────

pub struct ShippingAdapter {
    repo: ShippingRepo,
}

impl ShippingAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: ShippingRepo::new(pool),
        }
    }
}

#[async_trait]
impl ShippingPort for ShippingAdapter {
    async fn create_shipment(
        &self,
        order_id: Uuid,
        carrier: &str,
        tracking_number: &str,
        tracking_url: &str,
    ) -> Result<shipping_repo::ShipmentRow, sqlx::Error> {
        self.repo
            .create_shipment(order_id, carrier, tracking_number, tracking_url)
            .await
    }
    async fn mark_order_shipped(&self, order_id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.mark_order_shipped(order_id).await
    }
    async fn find_order_contact_info(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(String, String, String, String, String)>, sqlx::Error> {
        self.repo.find_order_contact_info(order_id).await
    }
    async fn find_latest_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<shipping_repo::ShipmentRow>, sqlx::Error> {
        self.repo.find_latest_by_order(order_id).await
    }
}

// ── Refunds ────────────────────────────────────────────────────────

pub struct RefundAdapter {
    repo: RefundRepo,
}

impl RefundAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: RefundRepo::new(pool),
        }
    }
}

#[async_trait]
impl RefundPort for RefundAdapter {
    async fn create_capped(
        &self,
        order_id: Uuid,
        payment_id: Option<Uuid>,
        amount: Decimal,
        reason: &str,
        captured: Decimal,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        self.repo
            .create_capped(order_id, payment_id, amount, reason, captured)
            .await
    }
    async fn mark_processing(&self, id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.mark_processing(id).await
    }
    async fn count_all(&self) -> Result<i64, sqlx::Error> {
        self.repo.count_all().await
    }
    async fn sum_completed_amount(&self) -> Result<Decimal, sqlx::Error> {
        self.repo.sum_completed_amount().await
    }
    async fn count_by_status(&self) -> Result<Vec<(String, i64)>, sqlx::Error> {
        self.repo.count_by_status().await
    }
    async fn list_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Vec<refund_repo::RefundRow>, sqlx::Error> {
        self.repo.list_by_order(order_id).await
    }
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
    ) -> Result<Option<refund_repo::RefundRow>, sqlx::Error> {
        self.repo
            .request_refund_capped(
                order_id,
                payment_id,
                amount,
                reason_category,
                reason,
                customer_message,
                captured,
            )
            .await
    }
    async fn approve_refund(
        &self,
        id: Uuid,
        processed_by: Uuid,
        refund_method: &str,
        admin_notes: Option<&str>,
    ) -> Result<refund_repo::RefundRow, sqlx::Error> {
        self.repo
            .approve_refund(id, processed_by, refund_method, admin_notes)
            .await
    }
    async fn reject_refund(
        &self,
        id: Uuid,
        processed_by: Uuid,
        admin_notes: Option<&str>,
    ) -> Result<refund_repo::RefundRow, sqlx::Error> {
        self.repo.reject_refund(id, processed_by, admin_notes).await
    }
    async fn mark_return_received(
        &self,
        id: Uuid,
        tracking_number: Option<&str>,
    ) -> Result<refund_repo::RefundRow, sqlx::Error> {
        self.repo.mark_return_received(id, tracking_number).await
    }
    async fn process_refund(
        &self,
        id: Uuid,
        processed_by: Uuid,
    ) -> Result<refund_repo::RefundRow, sqlx::Error> {
        self.repo.process_refund(id, processed_by).await
    }
    async fn find_by_id(&self, id: Uuid) -> Result<Option<refund_repo::RefundRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn list_pending(&self) -> Result<Vec<refund_repo::RefundRow>, sqlx::Error> {
        self.repo.list_pending().await
    }
    async fn list_with_filters(
        &self,
        status: Option<&str>,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<refund_repo::RefundRow>, i64), sqlx::Error> {
        self.repo.list_with_filters(status, page, limit).await
    }
    async fn sum_refundable_by_order(&self, order_id: Uuid) -> Result<Decimal, sqlx::Error> {
        self.repo.sum_refundable_by_order(order_id).await
    }
}

// ── Shipping claims ─────────────────────────────────────────────────

pub struct ClaimAdapter {
    repo: ClaimRepo,
}

impl ClaimAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: ClaimRepo::new(pool),
        }
    }
}

#[async_trait]
impl ClaimPort for ClaimAdapter {
    async fn list(
        &self,
        status: Option<&str>,
    ) -> Result<Vec<claim_repo::ShippingClaimRow>, sqlx::Error> {
        self.repo.list(status).await
    }
    async fn list_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Vec<claim_repo::ShippingClaimRow>, sqlx::Error> {
        self.repo.list_by_order(order_id).await
    }
    async fn find_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<claim_repo::ShippingClaimRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn create(
        &self,
        order_id: Uuid,
        claim_type: &str,
        requested_remedy: Option<&str>,
        business_days_delayed: i32,
        delay_threshold_bd: i32,
        created_by: &str,
    ) -> Result<claim_repo::ShippingClaimRow, sqlx::Error> {
        self.repo
            .create(
                order_id,
                claim_type,
                requested_remedy,
                business_days_delayed,
                delay_threshold_bd,
                created_by,
            )
            .await
    }
    async fn resolve(
        &self,
        id: Uuid,
        remedy: &str,
        resolution_note: Option<&str>,
        resolved_by: &str,
    ) -> Result<Option<claim_repo::ShippingClaimRow>, sqlx::Error> {
        self.repo
            .resolve(id, remedy, resolution_note, resolved_by)
            .await
    }
    async fn count_open_for_order(&self, order_id: Uuid) -> Result<i64, sqlx::Error> {
        self.repo.count_open_for_order(order_id).await
    }
}

// ── Addresses ──────────────────────────────────────────────────────

pub struct AddressAdapter {
    repo: AddressRepo,
}

impl AddressAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: AddressRepo::new(pool),
        }
    }
}

#[async_trait]
impl AddressPort for AddressAdapter {
    async fn list_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<address_repo::AddressRow>, sqlx::Error> {
        self.repo.list_by_user(user_id).await
    }
    async fn clear_defaults(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.clear_defaults(user_id).await
    }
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
    ) -> Result<Uuid, sqlx::Error> {
        self.repo
            .create(
                user_id, label, line1, line2, city, county, postcode, country, is_default,
            )
            .await
    }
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
    ) -> Result<bool, sqlx::Error> {
        self.repo
            .update(
                id, user_id, label, line1, line2, city, county, postcode, country, is_default,
            )
            .await
    }
    async fn delete(&self, id: Uuid, user_id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.delete(id, user_id).await
    }
}

// ── Audit ──────────────────────────────────────────────────────────

pub struct AuditAdapter {
    repo: AuditRepo,
}

impl AuditAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: AuditRepo::new(pool),
        }
    }
}

#[async_trait]
impl AuditPort for AuditAdapter {
    async fn list(
        &self,
        limit: i64,
        offset: i64,
        entity_type: Option<&str>,
        entity_id: Option<&str>,
    ) -> Result<Vec<audit_repo::AuditRow>, sqlx::Error> {
        self.repo.list(limit, offset, entity_type, entity_id).await
    }
    async fn insert(
        &self,
        user_id: Option<Uuid>,
        action: &str,
        entity_type: &str,
        entity_id: Option<Uuid>,
        changes: Option<&serde_json::Value>,
    ) -> Result<(), sqlx::Error> {
        self.repo
            .insert(user_id, action, entity_type, entity_id, changes)
            .await
    }
    async fn delete_older_than_5_years(&self) -> Result<u64, sqlx::Error> {
        self.repo.delete_older_than_5_years().await
    }
}

// ── GDPR ───────────────────────────────────────────────────────────

pub struct GdprAdapter {
    repo: GdprRepo,
}

impl GdprAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: GdprRepo::new(pool),
        }
    }
}

#[async_trait]
impl GdprPort for GdprAdapter {
    async fn list_orders_by_email(
        &self,
        email: &str,
    ) -> Result<Vec<gdpr_repo::OrderBasicRow>, sqlx::Error> {
        self.repo.list_orders_by_email(email).await
    }
    async fn list_order_history_by_email(
        &self,
        email: &str,
    ) -> Result<Vec<gdpr_repo::OrderBasicRow>, sqlx::Error> {
        self.repo.list_order_history_by_email(email).await
    }
    async fn list_addresses_by_user_email(
        &self,
        email: &str,
    ) -> Result<Vec<gdpr_repo::AddressBasicRow>, sqlx::Error> {
        self.repo.list_addresses_by_user_email(email).await
    }
    async fn anonymize_orders_by_email(
        &self,
        anonymized_email: &str,
        email: &str,
    ) -> Result<(), sqlx::Error> {
        self.repo
            .anonymize_orders_by_email(anonymized_email, email)
            .await
    }
    async fn anonymize_addresses_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.anonymize_addresses_by_user(user_id).await
    }
    async fn delete_refresh_tokens_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.delete_refresh_tokens_by_user(user_id).await
    }
    async fn anonymize_audit_logs_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.anonymize_audit_logs_by_user(user_id).await
    }
    async fn delete_auth_sessions_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.delete_auth_sessions_by_user(user_id).await
    }
    async fn delete_mfa_factors_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.delete_mfa_factors_by_user(user_id).await
    }
    async fn delete_login_attempts_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.delete_login_attempts_by_user(user_id).await
    }
    async fn delete_identity_links_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.delete_identity_links_by_user(user_id).await
    }
    async fn pseudonymize_consent_receipts(
        &self,
        email: &str,
        hashed: &str,
    ) -> Result<(), sqlx::Error> {
        self.repo.pseudonymize_consent_receipts(email, hashed).await
    }
    async fn record_gdpr_audit(
        &self,
        subject_hash: &str,
        operation: &str,
        actor: &str,
        details: serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        self.repo
            .record_gdpr_audit(subject_hash, operation, actor, details)
            .await
    }
    async fn anonymize_notifications_by_email(
        &self,
        anonymized_email: &str,
        email: &str,
    ) -> Result<(), sqlx::Error> {
        self.repo
            .anonymize_notifications_by_email(anonymized_email, email)
            .await
    }
    async fn delete_old_notification_queue_entries(&self) -> Result<u64, sqlx::Error> {
        self.repo.delete_old_notification_queue_entries().await
    }
    async fn list_sessions_by_user(&self, user_id: Uuid) -> Result<serde_json::Value, sqlx::Error> {
        self.repo.list_sessions_by_user(user_id).await
    }
    async fn list_login_attempts_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<serde_json::Value, sqlx::Error> {
        self.repo.list_login_attempts_by_user(user_id).await
    }
    async fn list_email_changes_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<serde_json::Value, sqlx::Error> {
        self.repo.list_email_changes_by_user(user_id).await
    }
    async fn list_credit_by_user(&self, user_id: Uuid) -> Result<serde_json::Value, sqlx::Error> {
        self.repo.list_credit_by_user(user_id).await
    }
    async fn list_reviews_by_user(&self, user_id: Uuid) -> Result<serde_json::Value, sqlx::Error> {
        self.repo.list_reviews_by_user(user_id).await
    }
    async fn list_wishlist_by_user(&self, user_id: Uuid) -> Result<serde_json::Value, sqlx::Error> {
        self.repo.list_wishlist_by_user(user_id).await
    }
    async fn list_email_log_by_email(&self, email: &str) -> Result<serde_json::Value, sqlx::Error> {
        self.repo.list_email_log_by_email(email).await
    }
    async fn anonymize_email_log_by_email(&self, email: &str) -> Result<u64, sqlx::Error> {
        self.repo.anonymize_email_log_by_email(email).await
    }
}

// ── FENA ───────────────────────────────────────────────────────────

pub struct FenaAdapter {
    repo: FenaRepo,
}

impl FenaAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: FenaRepo::new(pool),
        }
    }
}

#[async_trait]
impl FenaPort for FenaAdapter {
    async fn find_by_id(&self, id: Uuid) -> Result<Option<fena_repo::FenaPaymentRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn find_pending_payment_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal)>, sqlx::Error> {
        self.repo.find_pending_payment_order(order_id).await
    }
    async fn create_payment(
        &self,
        order_id: Uuid,
        fena_payment_id: &str,
        amount: Decimal,
        checkout_url: &str,
    ) -> Result<Uuid, sqlx::Error> {
        self.repo
            .create_payment(order_id, fena_payment_id, amount, checkout_url)
            .await
    }
    async fn get_status_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<fena_repo::FenaStatusRow>, sqlx::Error> {
        self.repo.get_status_by_order(order_id).await
    }
    async fn latest_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<fena_repo::FenaPaymentRow>, sqlx::Error> {
        self.repo.latest_by_order(order_id).await
    }
    async fn list_pending_for_reconciliation(
        &self,
        max_age_hours: i64,
    ) -> Result<Vec<fena_repo::FenaPaymentRow>, sqlx::Error> {
        self.repo
            .list_pending_for_reconciliation(max_age_hours)
            .await
    }
    async fn mark_abandoned(&self, payment_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.mark_abandoned(payment_id).await
    }

    async fn find_by_fena_payment_id(
        &self,
        fena_payment_id: &str,
    ) -> Result<Option<(Uuid, Uuid, String)>, sqlx::Error> {
        self.repo.find_by_fena_payment_id(fena_payment_id).await
    }
    async fn update_payment_status(
        &self,
        payment_id: Uuid,
        status: &str,
        paid_at: Option<DateTime<Utc>>,
    ) -> Result<(), sqlx::Error> {
        self.repo
            .update_payment_status(payment_id, status, paid_at)
            .await
    }
    async fn mark_order_paid(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.mark_order_paid(order_id).await
    }
    async fn get_order_email_details(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(String, String, String, Decimal, Decimal)>, sqlx::Error> {
        self.repo.get_order_email_details(order_id).await
    }
}

// ── Purchase Orders (B2B) ──────────────────────────────────────────

pub struct PurchaseOrderAdapter {
    repo: PurchaseOrderRepo,
}

impl PurchaseOrderAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: PurchaseOrderRepo::new(pool),
        }
    }
}

#[async_trait]
impl PurchaseOrderPort for PurchaseOrderAdapter {
    async fn create(
        &self,
        input: po_repo::CreatePurchaseOrder,
    ) -> Result<po_repo::PurchaseOrderRow, sqlx::Error> {
        self.repo.create(input).await
    }
    async fn find_by_id(&self, id: Uuid) -> Result<Option<po_repo::PurchaseOrderRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn find_by_po_number(
        &self,
        po_number: &str,
    ) -> Result<Option<po_repo::PurchaseOrderRow>, sqlx::Error> {
        self.repo.find_by_po_number(po_number).await
    }
    async fn list_by_status(
        &self,
        status: &str,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<po_repo::PurchaseOrderRow>, i64), sqlx::Error> {
        self.repo.list_by_status(status, page, limit).await
    }
    async fn list_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<po_repo::PurchaseOrderRow>, sqlx::Error> {
        self.repo.list_by_user(user_id).await
    }
    async fn update_status(
        &self,
        id: Uuid,
        status: &str,
    ) -> Result<po_repo::PurchaseOrderRow, sqlx::Error> {
        self.repo.update_status(id, status).await
    }
    async fn list_pending(&self) -> Result<Vec<po_repo::PurchaseOrderRow>, sqlx::Error> {
        self.repo.list_pending().await
    }
}

// ── Promo codes ────────────────────────────────────────────────────

pub struct PromoAdapter {
    repo: PromoRepo,
}

impl PromoAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: PromoRepo::new(pool),
        }
    }
}

#[async_trait]
impl PromoPort for PromoAdapter {
    async fn create(
        &self,
        input: promo_repo::CreatePromoCode,
    ) -> Result<promo_repo::PromoCodeRow, sqlx::Error> {
        self.repo.create(input).await
    }
    async fn find_by_code(
        &self,
        code: &str,
    ) -> Result<Option<promo_repo::PromoCodeRow>, sqlx::Error> {
        self.repo.find_by_code(code).await
    }
    async fn find_by_id(&self, id: Uuid) -> Result<Option<promo_repo::PromoCodeRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn find_attached_recovery_promo(
        &self,
        order_id: Uuid,
        code: &str,
    ) -> Result<Option<promo_repo::PromoCodeRow>, sqlx::Error> {
        self.repo.find_attached_recovery_promo(order_id, code).await
    }
    async fn find_recovery_promo_for_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<promo_repo::PromoCodeRow>, sqlx::Error> {
        self.repo.find_recovery_promo_for_order(order_id).await
    }
    async fn list_active(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<promo_repo::PromoCodeRow>, i64), sqlx::Error> {
        self.repo.list_active(page, limit).await
    }
    async fn list_all(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<promo_repo::PromoCodeRow>, i64), sqlx::Error> {
        self.repo.list_all(page, limit).await
    }
    async fn update(
        &self,
        id: Uuid,
        input: promo_repo::UpdatePromoCode,
    ) -> Result<promo_repo::PromoCodeRow, sqlx::Error> {
        self.repo.update(id, input).await
    }
    async fn deactivate(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.deactivate(id).await
    }
    async fn record_usage(
        &self,
        promo_code_id: Uuid,
        order_id: Uuid,
        user_email: &str,
        discount_applied: Decimal,
    ) -> Result<(), sqlx::Error> {
        self.repo
            .record_usage(promo_code_id, order_id, user_email, discount_applied)
            .await
    }
    async fn count_uses(&self, promo_code_id: Uuid) -> Result<i64, sqlx::Error> {
        self.repo.count_uses(promo_code_id).await
    }
    async fn count_uses_by_email(
        &self,
        promo_code_id: Uuid,
        email: &str,
    ) -> Result<i64, sqlx::Error> {
        self.repo.count_uses_by_email(promo_code_id, email).await
    }
}

// ── Tax rates ──────────────────────────────────────────────────────

pub struct TaxAdapter {
    repo: TaxRepo,
}

impl TaxAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: TaxRepo::new(pool),
        }
    }
}

#[async_trait]
impl TaxPort for TaxAdapter {
    async fn find_by_country(
        &self,
        country_code: &str,
        region: Option<&str>,
    ) -> Result<Option<tax_repo::TaxRateRow>, sqlx::Error> {
        self.repo.find_by_country(country_code, region).await
    }
    async fn list_all(&self) -> Result<Vec<tax_repo::TaxRateRow>, sqlx::Error> {
        self.repo.list_all().await
    }
    async fn upsert(
        &self,
        input: tax_repo::UpsertTaxRate,
    ) -> Result<tax_repo::TaxRateRow, sqlx::Error> {
        self.repo.upsert(input).await
    }
}

// ── Wishlist ───────────────────────────────────────────────────────

pub struct WishlistAdapter {
    repo: WishlistRepo,
}

impl WishlistAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: WishlistRepo::new(pool),
        }
    }
}

#[async_trait]
impl WishlistPort for WishlistAdapter {
    async fn add(&self, user_id: Uuid, product_id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.add(user_id, product_id).await
    }
    async fn remove(&self, user_id: Uuid, product_id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.remove(user_id, product_id).await
    }
    async fn list_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<wishlist_repo::WishlistItemRow>, sqlx::Error> {
        self.repo.list_by_user(user_id).await
    }
    async fn contains(&self, user_id: Uuid, product_id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.contains(user_id, product_id).await
    }
    async fn count(&self, user_id: Uuid) -> Result<i64, sqlx::Error> {
        self.repo.count(user_id).await
    }
    async fn clear(&self, user_id: Uuid) -> Result<u64, sqlx::Error> {
        self.repo.clear(user_id).await
    }
    async fn remove_by_product(&self, product_id: Uuid) -> Result<u64, sqlx::Error> {
        self.repo.remove_by_product(product_id).await
    }
}

// ── Notification preferences ───────────────────────────────────────

pub struct NotificationPrefsAdapter {
    repo: NotificationPrefsRepo,
}

impl NotificationPrefsAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: NotificationPrefsRepo::new(pool),
        }
    }
}

#[async_trait]
impl NotificationPrefsPort for NotificationPrefsAdapter {
    async fn get_or_create(
        &self,
        user_id: Uuid,
    ) -> Result<notification_prefs_repo::NotificationPrefsRow, sqlx::Error> {
        self.repo.get_or_create(user_id).await
    }
    async fn update(
        &self,
        user_id: Uuid,
        input: notification_prefs_repo::UpdateNotificationPrefs,
    ) -> Result<notification_prefs_repo::NotificationPrefsRow, sqlx::Error> {
        self.repo.update(user_id, input).await
    }
    async fn is_enabled(
        &self,
        user_id: Uuid,
        channel: notification_prefs_repo::NotificationChannel,
    ) -> Result<bool, sqlx::Error> {
        self.repo.is_enabled(user_id, channel).await
    }
}

// ── Feature flags ──────────────────────────────────────────────────

pub struct FeatureFlagAdapter {
    repo: FeatureFlagRepo,
}

impl FeatureFlagAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: FeatureFlagRepo::new(pool),
        }
    }
}

#[async_trait]
impl FeatureFlagPort for FeatureFlagAdapter {
    async fn list_all(&self) -> Result<Vec<feature_flag_repo::FeatureOverrideRow>, sqlx::Error> {
        self.repo.list_all().await
    }
    async fn find_by_key(
        &self,
        feature_key: &str,
    ) -> Result<Option<feature_flag_repo::FeatureOverrideRow>, sqlx::Error> {
        self.repo.find_by_key(feature_key).await
    }
    async fn upsert(
        &self,
        feature_key: &str,
        is_enabled: bool,
        updated_by: Uuid,
    ) -> Result<feature_flag_repo::FeatureOverrideRow, sqlx::Error> {
        self.repo.upsert(feature_key, is_enabled, updated_by).await
    }
    async fn delete(&self, feature_key: &str) -> Result<bool, sqlx::Error> {
        self.repo.delete(feature_key).await
    }
}

// ── Stripe payments ────────────────────────────────────────────────

pub struct StripeAdapter {
    repo: StripeRepo,
}

impl StripeAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: StripeRepo::new(pool),
        }
    }
}

#[async_trait]
impl StripePort for StripeAdapter {
    async fn create(
        &self,
        input: stripe_repo::CreateStripePayment,
    ) -> Result<stripe_repo::StripePaymentRow, sqlx::Error> {
        self.repo.create(input).await
    }
    async fn find_by_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<stripe_repo::StripePaymentRow>, sqlx::Error> {
        self.repo.find_by_order_id(order_id).await
    }
    async fn find_by_intent_id(
        &self,
        payment_intent_id: &str,
    ) -> Result<Option<stripe_repo::StripePaymentRow>, sqlx::Error> {
        self.repo.find_by_intent_id(payment_intent_id).await
    }
    async fn mark_confirmed(
        &self,
        payment_intent_id: &str,
        payment_method_id: Option<&str>,
        card_brand: Option<&str>,
        card_last4: Option<&str>,
        receipt_url: Option<&str>,
        payment_method_type: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        self.repo
            .mark_confirmed(
                payment_intent_id,
                payment_method_id,
                card_brand,
                card_last4,
                receipt_url,
                payment_method_type,
            )
            .await
    }

    async fn count_allowance_payments_for_email_today(
        &self,
        email: &str,
    ) -> Result<i64, sqlx::Error> {
        self.repo
            .count_allowance_payments_for_email_today(email)
            .await
    }
}

// ── Fraud scores ───────────────────────────────────────────────────

pub struct FraudAdapter {
    repo: FraudRepo,
}

impl FraudAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: FraudRepo::new(pool),
        }
    }
}

#[async_trait]
impl FraudPort for FraudAdapter {
    async fn create(
        &self,
        input: fraud_repo::CreateFraudScore,
    ) -> Result<fraud_repo::FraudScoreRow, sqlx::Error> {
        self.repo.create(input).await
    }
    async fn find_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<fraud_repo::FraudScoreRow>, sqlx::Error> {
        self.repo.find_by_order(order_id).await
    }
    async fn list_pending_reviews(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<fraud_repo::FraudScoreRow>, i64), sqlx::Error> {
        self.repo.list_pending_reviews(page, limit).await
    }
    async fn resolve(
        &self,
        order_id: Uuid,
        reviewed_by: Uuid,
        decision: &str,
        notes: Option<&str>,
    ) -> Result<fraud_repo::FraudScoreRow, sqlx::Error> {
        self.repo
            .resolve(order_id, reviewed_by, decision, notes)
            .await
    }
}

// ── Loyalty ────────────────────────────────────────────────────────

pub struct LoyaltyAdapter {
    repo: LoyaltyRepo,
}

impl LoyaltyAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: LoyaltyRepo::new(pool),
        }
    }
}

#[async_trait]
impl LoyaltyPort for LoyaltyAdapter {
    async fn get_or_create(
        &self,
        user_id: Uuid,
    ) -> Result<loyalty_repo::LoyaltyAccountRow, sqlx::Error> {
        self.repo.get_or_create(user_id).await
    }
    async fn award_for_order(
        &self,
        user_id: Uuid,
        order_id: Uuid,
        points: i32,
    ) -> Result<loyalty_repo::LoyaltyTxRow, sqlx::Error> {
        self.repo.award_for_order(user_id, order_id, points).await
    }
    async fn redeem(
        &self,
        user_id: Uuid,
        points: i32,
        order_id: Option<Uuid>,
    ) -> Result<loyalty_repo::LoyaltyTxRow, sqlx::Error> {
        self.repo.redeem(user_id, points, order_id).await
    }
    async fn list_transactions(
        &self,
        user_id: Uuid,
        limit: i64,
    ) -> Result<Vec<loyalty_repo::LoyaltyTxRow>, sqlx::Error> {
        self.repo.list_transactions(user_id, limit).await
    }
    async fn expire_old_points(&self) -> Result<u64, sqlx::Error> {
        self.repo.expire_old_points().await
    }
    async fn list_rewards(&self) -> Result<Vec<loyalty_repo::RewardRow>, sqlx::Error> {
        self.repo.list_rewards().await
    }
    async fn claim_reward(
        &self,
        user_id: Uuid,
        reward_id: Uuid,
    ) -> Result<loyalty_repo::VoucherRow, sqlx::Error> {
        self.repo.claim_reward(user_id, reward_id).await
    }
    async fn list_vouchers(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<loyalty_repo::VoucherRow>, sqlx::Error> {
        self.repo.list_vouchers(user_id).await
    }
    async fn find_active_voucher(
        &self,
        user_id: Uuid,
        code: &str,
    ) -> Result<Option<loyalty_repo::VoucherRow>, sqlx::Error> {
        self.repo.find_active_voucher(user_id, code).await
    }
    async fn consume_voucher(
        &self,
        user_id: Uuid,
        code: &str,
        order_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        self.repo.consume_voucher(user_id, code, order_id).await
    }
}

// ── PayPal payments ────────────────────────────────────────────────

pub struct PayPalAdapter {
    repo: PayPalRepo,
}

impl PayPalAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: PayPalRepo::new(pool),
        }
    }
}

#[async_trait]
impl PayPalPort for PayPalAdapter {
    async fn create(
        &self,
        order_id: Uuid,
        paypal_order_id: &str,
        amount: i64,
        currency: &str,
    ) -> Result<paypal_repo::PayPalPaymentRow, sqlx::Error> {
        self.repo
            .create(order_id, paypal_order_id, amount, currency)
            .await
    }
    async fn find_by_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<paypal_repo::PayPalPaymentRow>, sqlx::Error> {
        self.repo.find_by_order_id(order_id).await
    }
    async fn find_by_paypal_id(
        &self,
        paypal_order_id: &str,
    ) -> Result<Option<paypal_repo::PayPalPaymentRow>, sqlx::Error> {
        self.repo.find_by_paypal_id(paypal_order_id).await
    }
    async fn mark_captured(
        &self,
        paypal_order_id: &str,
        capture_id: &str,
        payer_email: Option<&str>,
        payer_name: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        self.repo
            .mark_captured(paypal_order_id, capture_id, payer_email, payer_name)
            .await
    }
}

// ── Tier pricing ───────────────────────────────────────────────────

pub struct TierPricingAdapter {
    repo: TierPricingRepo,
}

impl TierPricingAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: TierPricingRepo::new(pool),
        }
    }
}

#[async_trait]
impl TierPricingPort for TierPricingAdapter {
    async fn list_for_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<tier_pricing_repo::TierPricingRow>, sqlx::Error> {
        self.repo.list_for_product(product_id).await
    }
    async fn find_best_tier(
        &self,
        product_id: Uuid,
        quantity: i32,
    ) -> Result<Option<tier_pricing_repo::TierPricingRow>, sqlx::Error> {
        self.repo.find_best_tier(product_id, quantity).await
    }
    async fn create(
        &self,
        input: tier_pricing_repo::CreateTierPricing,
    ) -> Result<tier_pricing_repo::TierPricingRow, sqlx::Error> {
        self.repo.create(input).await
    }
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.delete(id).await
    }
}

// ── Customer groups ────────────────────────────────────────────────

pub struct CustomerGroupAdapter {
    repo: CustomerGroupRepo,
}

impl CustomerGroupAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: CustomerGroupRepo::new(pool),
        }
    }
}

#[async_trait]
impl CustomerGroupPort for CustomerGroupAdapter {
    async fn list_all(&self) -> Result<Vec<customer_group_repo::CustomerGroupRow>, sqlx::Error> {
        self.repo.list_all().await
    }
    async fn create(
        &self,
        input: customer_group_repo::CreateGroup,
    ) -> Result<customer_group_repo::CustomerGroupRow, sqlx::Error> {
        self.repo.create(input).await
    }
    async fn update(
        &self,
        id: Uuid,
        input: customer_group_repo::UpdateGroup,
    ) -> Result<customer_group_repo::CustomerGroupRow, sqlx::Error> {
        self.repo.update(id, input).await
    }
    async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.delete(id).await
    }
    async fn get_user_group(
        &self,
        user_id: Uuid,
    ) -> Result<Option<customer_group_repo::CustomerGroupRow>, sqlx::Error> {
        self.repo.get_user_group(user_id).await
    }
    async fn assign_user(
        &self,
        user_id: Uuid,
        group_id: Uuid,
        assigned_by: Uuid,
    ) -> Result<(), sqlx::Error> {
        self.repo.assign_user(user_id, group_id, assigned_by).await
    }
    async fn unassign_user(&self, user_id: Uuid, group_id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.unassign_user(user_id, group_id).await
    }
    async fn list_user_assignments(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<customer_group_repo::CustomerGroupRow>, sqlx::Error> {
        self.repo.list_user_assignments(user_id).await
    }
}

// ── Wallid payments ────────────────────────────────────────────────

pub struct WallidAdapter {
    repo: WallidRepo,
}

impl WallidAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: WallidRepo::new(pool),
        }
    }
}

#[async_trait]
impl WallidPort for WallidAdapter {
    async fn create(
        &self,
        order_id: Uuid,
        wallid_payment_id: Option<&str>,
        amount: i64,
        currency: &str,
        checkout_url: Option<&str>,
    ) -> Result<wallid_repo::WallidPaymentRow, sqlx::Error> {
        self.repo
            .create(order_id, wallid_payment_id, amount, currency, checkout_url)
            .await
    }
    async fn find_by_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<wallid_repo::WallidPaymentRow>, sqlx::Error> {
        self.repo.find_by_order_id(order_id).await
    }
    async fn list_pending_for_reconciliation(
        &self,
        max_age_hours: i64,
    ) -> Result<Vec<wallid_repo::WallidPaymentRow>, sqlx::Error> {
        self.repo
            .list_pending_for_reconciliation(max_age_hours)
            .await
    }
    async fn mark_abandoned(&self, wallid_payment_id: &str) -> Result<(), sqlx::Error> {
        self.repo.mark_abandoned(wallid_payment_id).await
    }
    async fn find_by_wallid_id(
        &self,
        wallid_payment_id: &str,
    ) -> Result<Option<wallid_repo::WallidPaymentRow>, sqlx::Error> {
        self.repo.find_by_wallid_id(wallid_payment_id).await
    }
    async fn mark_completed(
        &self,
        wallid_payment_id: &str,
        payer_name: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        self.repo
            .mark_completed(wallid_payment_id, payer_name)
            .await
    }
    async fn mark_failed(&self, wallid_payment_id: &str) -> Result<bool, sqlx::Error> {
        self.repo.mark_failed(wallid_payment_id).await
    }
}

// ── Email log ──────────────────────────────────────────────────────

pub struct EmailLogAdapter {
    pub repo: EmailLogRepo,
}

#[async_trait]
impl EmailLogPort for EmailLogAdapter {
    async fn insert(
        &self,
        input: email_log_repo::InsertEmailLog,
    ) -> Result<email_log_repo::EmailLogRow, sqlx::Error> {
        self.repo.insert(input).await
    }
    async fn list(
        &self,
        filters: &email_log_repo::EmailLogFilters,
    ) -> Result<(Vec<email_log_repo::EmailLogRow>, i64), sqlx::Error> {
        self.repo.list(filters).await
    }
    async fn list_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Vec<email_log_repo::EmailLogRow>, sqlx::Error> {
        self.repo.list_by_order(order_id).await
    }
    async fn find_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<email_log_repo::EmailLogRow>, sqlx::Error> {
        self.repo.find_by_id(id).await
    }
    async fn set_html_body(&self, id: Uuid, html_body: &str) -> Result<(), sqlx::Error> {
        self.repo.set_html_body(id, html_body).await
    }
    async fn update_delivery_status(
        &self,
        provider_id: &str,
        delivery_status: &str,
        bounce_reason: Option<&str>,
    ) -> Result<u64, sqlx::Error> {
        self.repo
            .update_delivery_status(provider_id, delivery_status, bounce_reason)
            .await
    }
    async fn recipient_for_provider_id(
        &self,
        provider_id: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        self.repo.recipient_for_provider_id(provider_id).await
    }
}

// ── SEO redirects ──────────────────────────────────────────────────

pub struct SeoRedirectAdapter {
    pub repo: SeoRedirectRepo,
}

impl SeoRedirectAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: SeoRedirectRepo::new(pool),
        }
    }
}

#[async_trait]
impl SeoRedirectPort for SeoRedirectAdapter {
    async fn lookup(
        &self,
        source_path: &str,
    ) -> Result<Option<seo_redirect_repo::SeoRedirectRow>, sqlx::Error> {
        self.repo.lookup(source_path).await
    }
    async fn list(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<seo_redirect_repo::SeoRedirectRow>, i64), sqlx::Error> {
        self.repo.list(limit, offset).await
    }
    async fn list_active_public(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<seo_redirect_repo::SeoRedirectRow>, sqlx::Error> {
        self.repo.list_active_public(limit, offset).await
    }
    async fn insert(
        &self,
        input: &seo_redirect_repo::CreateSeoRedirect,
    ) -> Result<seo_redirect_repo::SeoRedirectRow, sqlx::Error> {
        self.repo.insert(input).await
    }
    async fn update(
        &self,
        id: Uuid,
        input: &seo_redirect_repo::UpdateSeoRedirect,
    ) -> Result<seo_redirect_repo::SeoRedirectRow, sqlx::Error> {
        self.repo.update(id, input).await
    }
    async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.delete(id).await
    }
    async fn bulk_insert(
        &self,
        redirects: &[seo_redirect_repo::CreateSeoRedirect],
    ) -> Result<u64, sqlx::Error> {
        self.repo.bulk_insert(redirects).await
    }
}

// ── SEO backlinks ──────────────────────────────────────────────────

pub struct SeoBacklinkAdapter {
    pub repo: SeoBacklinkRepo,
}

impl SeoBacklinkAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: SeoBacklinkRepo::new(pool),
        }
    }
}

#[async_trait]
impl SeoBacklinkPort for SeoBacklinkAdapter {
    async fn insert(
        &self,
        input: &seo_backlink_repo::CreateSeoBacklink,
    ) -> Result<seo_backlink_repo::SeoBacklinkRow, sqlx::Error> {
        self.repo.insert(input).await
    }
    async fn list(
        &self,
        limit: i64,
        offset: i64,
        filter: &seo_backlink_repo::BacklinkFilter,
    ) -> Result<(Vec<seo_backlink_repo::SeoBacklinkRow>, i64), sqlx::Error> {
        self.repo.list(limit, offset, filter).await
    }
    async fn update(
        &self,
        id: Uuid,
        input: &seo_backlink_repo::UpdateSeoBacklink,
    ) -> Result<seo_backlink_repo::SeoBacklinkRow, sqlx::Error> {
        self.repo.update(id, input).await
    }
    async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.delete(id).await
    }
    async fn stats(&self) -> Result<seo_backlink_repo::SeoBacklinkStats, sqlx::Error> {
        self.repo.stats().await
    }
}

// ── SEO internal links ─────────────────────────────────────────────

pub struct SeoInternalLinkAdapter {
    pub repo: SeoInternalLinkRepo,
}

impl SeoInternalLinkAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: SeoInternalLinkRepo::new(pool),
        }
    }
}

#[async_trait]
impl SeoInternalLinkPort for SeoInternalLinkAdapter {
    async fn get_for_source(
        &self,
        source_type: &str,
        source_slug: &str,
    ) -> Result<Vec<seo_internal_link_repo::SeoInternalLinkRow>, sqlx::Error> {
        self.repo.get_for_source(source_type, source_slug).await
    }
    async fn list(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<seo_internal_link_repo::SeoInternalLinkRow>, i64), sqlx::Error> {
        self.repo.list(limit, offset).await
    }
    async fn insert(
        &self,
        input: &seo_internal_link_repo::CreateSeoInternalLink,
    ) -> Result<seo_internal_link_repo::SeoInternalLinkRow, sqlx::Error> {
        self.repo.insert(input).await
    }
    async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.delete(id).await
    }
}

// ── SEO glossary ───────────────────────────────────────────────────

pub struct SeoGlossaryAdapter {
    pub repo: SeoGlossaryRepo,
}

impl SeoGlossaryAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: SeoGlossaryRepo::new(pool),
        }
    }
}

#[async_trait]
impl SeoGlossaryPort for SeoGlossaryAdapter {
    async fn get_by_slug(
        &self,
        slug: &str,
    ) -> Result<Option<seo_glossary_repo::SeoGlossaryRow>, sqlx::Error> {
        self.repo.get_by_slug(slug).await
    }
    async fn list_published(
        &self,
        category: Option<&str>,
    ) -> Result<Vec<seo_glossary_repo::SeoGlossaryRow>, sqlx::Error> {
        self.repo.list_published(category).await
    }
    async fn list_all(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<seo_glossary_repo::SeoGlossaryRow>, i64), sqlx::Error> {
        self.repo.list_all(limit, offset).await
    }
    async fn insert(
        &self,
        input: &seo_glossary_repo::CreateSeoGlossary,
    ) -> Result<seo_glossary_repo::SeoGlossaryRow, sqlx::Error> {
        self.repo.insert(input).await
    }
    async fn update(
        &self,
        id: Uuid,
        input: &seo_glossary_repo::UpdateSeoGlossary,
    ) -> Result<seo_glossary_repo::SeoGlossaryRow, sqlx::Error> {
        self.repo.update(id, input).await
    }
    async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.delete(id).await
    }
}

// ── Customer Management ──────────────────────────────────────────

pub struct CustomerAdapter {
    pub repo: CustomerRepo,
}

impl CustomerAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: CustomerRepo::new(pool),
        }
    }
}

#[async_trait]
impl CustomerPort for CustomerAdapter {
    async fn list(
        &self,
        limit: i64,
        offset: i64,
        filter: &customer_repo::CustomerFilter,
    ) -> Result<(Vec<customer_repo::CustomerRow>, i64), sqlx::Error> {
        self.repo.list(limit, offset, filter).await
    }
    async fn get(&self, user_id: Uuid) -> Result<Option<customer_repo::CustomerRow>, sqlx::Error> {
        self.repo.get(user_id).await
    }
    async fn get_orders(
        &self,
        user_id: Uuid,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<customer_repo::CustomerOrderSummary>, sqlx::Error> {
        self.repo.get_orders(user_id, limit, offset).await
    }
    async fn update_metadata(
        &self,
        user_id: Uuid,
        input: &customer_repo::UpdateCustomerMetadata,
    ) -> Result<customer_repo::CustomerMetadataRow, sqlx::Error> {
        self.repo.update_metadata(user_id, input).await
    }
    async fn refresh_metadata(&self, email: &str) -> Result<(), sqlx::Error> {
        self.repo.refresh_metadata(email).await
    }
}

pub struct StockAdjustmentAdapter {
    pub repo: StockAdjustmentRepo,
}

impl StockAdjustmentAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: StockAdjustmentRepo::new(pool),
        }
    }
}

#[async_trait]
impl StockAdjustmentPort for StockAdjustmentAdapter {
    async fn create(
        &self,
        input: &customer_repo::CreateStockAdjustment,
        adjusted_by: Option<Uuid>,
    ) -> Result<customer_repo::StockAdjustmentRow, sqlx::Error> {
        self.repo.create(input, adjusted_by).await
    }
    async fn list_by_variant(
        &self,
        variant_id: Uuid,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<customer_repo::StockAdjustmentRow>, sqlx::Error> {
        self.repo.list_by_variant(variant_id, limit, offset).await
    }
    async fn list_all(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<customer_repo::StockAdjustmentRow>, i64), sqlx::Error> {
        self.repo.list_all(limit, offset).await
    }
}

// ── Alerting ─────────────────────────────────────────────────────

pub struct AlertAdapter {
    pub repo: AlertRepo,
}

impl AlertAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: AlertRepo::new(pool),
        }
    }
}

#[async_trait]
impl AlertPort for AlertAdapter {
    async fn list_rules(&self) -> Result<Vec<alert_repo::AlertRuleRow>, sqlx::Error> {
        self.repo.list_rules().await
    }
    async fn get_rule(&self, id: Uuid) -> Result<Option<alert_repo::AlertRuleRow>, sqlx::Error> {
        self.repo.get_rule(id).await
    }
    async fn create_rule(
        &self,
        input: &alert_repo::CreateAlertRule,
        created_by: Option<Uuid>,
    ) -> Result<alert_repo::AlertRuleRow, sqlx::Error> {
        self.repo.create_rule(input, created_by).await
    }
    async fn update_rule(
        &self,
        id: Uuid,
        input: &alert_repo::UpdateAlertRule,
    ) -> Result<alert_repo::AlertRuleRow, sqlx::Error> {
        self.repo.update_rule(id, input).await
    }
    async fn delete_rule(&self, id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.delete_rule(id).await
    }
    async fn log_trigger(
        &self,
        rule_id: Uuid,
        rule_name: &str,
        metric: &str,
        threshold: rust_decimal::Decimal,
        actual: rust_decimal::Decimal,
        channel: &str,
        status: &str,
    ) -> Result<alert_repo::AlertHistoryRow, sqlx::Error> {
        self.repo
            .log_trigger(
                rule_id, rule_name, metric, threshold, actual, channel, status,
            )
            .await
    }
    async fn list_history(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<alert_repo::AlertHistoryRow>, i64), sqlx::Error> {
        self.repo.list_history(limit, offset).await
    }
    async fn get_enabled_rules_for_metric(
        &self,
        metric: &str,
    ) -> Result<Vec<alert_repo::AlertRuleRow>, sqlx::Error> {
        self.repo.get_enabled_rules_for_metric(metric).await
    }
}

// ── Workflow Automation ──────────────────────────────────────────

pub struct WorkflowAdapter {
    pub repo: WorkflowRepo,
}

impl WorkflowAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: WorkflowRepo::new(pool),
        }
    }
}

#[async_trait]
impl WorkflowPort for WorkflowAdapter {
    async fn list_rules(&self) -> Result<Vec<workflow_repo::WorkflowRuleRow>, sqlx::Error> {
        self.repo.list_rules().await
    }
    async fn get_rule(
        &self,
        id: Uuid,
    ) -> Result<Option<workflow_repo::WorkflowRuleRow>, sqlx::Error> {
        self.repo.get_rule(id).await
    }
    async fn create_rule(
        &self,
        input: &workflow_repo::CreateWorkflowRule,
        created_by: Option<Uuid>,
    ) -> Result<workflow_repo::WorkflowRuleRow, sqlx::Error> {
        self.repo.create_rule(input, created_by).await
    }
    async fn update_rule(
        &self,
        id: Uuid,
        input: &workflow_repo::UpdateWorkflowRule,
    ) -> Result<workflow_repo::WorkflowRuleRow, sqlx::Error> {
        self.repo.update_rule(id, input).await
    }
    async fn delete_rule(&self, id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.delete_rule(id).await
    }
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
    ) -> Result<workflow_repo::WorkflowExecutionRow, sqlx::Error> {
        self.repo
            .log_execution(
                rule_id,
                rule_name,
                trigger_event,
                entity_type,
                entity_id,
                executed,
                failed,
                status,
                error,
            )
            .await
    }
    async fn list_executions(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<workflow_repo::WorkflowExecutionRow>, i64), sqlx::Error> {
        self.repo.list_executions(limit, offset).await
    }
    async fn get_enabled_for_trigger(
        &self,
        trigger_event: &str,
    ) -> Result<Vec<workflow_repo::WorkflowRuleRow>, sqlx::Error> {
        self.repo.get_enabled_for_trigger(trigger_event).await
    }
}

// ── Activity Feed ────────────────────────────────────────────────

pub struct ActivityFeedAdapter {
    pub repo: ActivityFeedRepo,
}

impl ActivityFeedAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: ActivityFeedRepo::new(pool),
        }
    }
}

#[async_trait]
impl ActivityFeedPort for ActivityFeedAdapter {
    async fn log(
        &self,
        input: &activity_feed_repo::CreateActivityEntry,
    ) -> Result<activity_feed_repo::ActivityFeedRow, sqlx::Error> {
        self.repo.log(input).await
    }
    async fn list(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<activity_feed_repo::ActivityFeedRow>, i64), sqlx::Error> {
        self.repo.list(limit, offset).await
    }
    async fn list_for_entity(
        &self,
        entity_type: &str,
        entity_id: Uuid,
        limit: i64,
    ) -> Result<Vec<activity_feed_repo::ActivityFeedRow>, sqlx::Error> {
        self.repo
            .list_for_entity(entity_type, entity_id, limit)
            .await
    }
    async fn recent(
        &self,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Vec<activity_feed_repo::ActivityFeedRow>, sqlx::Error> {
        self.repo.recent(since).await
    }
}

// ── FX Rates ──────────────────────────────────────────────────────

pub struct CheckoutSessionAdapter {
    repo: CheckoutSessionRepo,
}

impl CheckoutSessionAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: CheckoutSessionRepo::new(pool),
        }
    }
}

#[async_trait]
impl CheckoutSessionPort for CheckoutSessionAdapter {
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
    ) -> Result<checkout_session_repo::CheckoutSessionRow, sqlx::Error> {
        self.repo
            .upsert(
                email,
                cart,
                locale,
                display_currency,
                session_id,
                visitor_id,
                ip_address,
                country,
                city,
                latitude,
                longitude,
                referrer,
                utm_source,
                utm_medium,
                utm_campaign,
                utm_term,
                utm_content,
            )
            .await
    }
    async fn list_abandoned(
        &self,
        filters: &checkout_session_repo::CheckoutSessionFilters,
    ) -> Result<(Vec<checkout_session_repo::CheckoutSessionRow>, i64), sqlx::Error> {
        self.repo.list_abandoned(filters).await
    }
    async fn mark_converted(
        &self,
        email: &str,
        session_id: Uuid,
        order_id: Uuid,
    ) -> Result<u64, sqlx::Error> {
        self.repo.mark_converted(email, session_id, order_id).await
    }
    async fn purge_expired(&self, older_than: DateTime<Utc>) -> Result<u64, sqlx::Error> {
        self.repo.purge_expired(older_than).await
    }
    async fn find_by_converted_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<checkout_session_repo::CheckoutSessionRow>, sqlx::Error> {
        self.repo.find_by_converted_order_id(order_id).await
    }
}

pub struct FxRatesAdapter {
    repo: FxRatesRepo,
}

impl FxRatesAdapter {
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: FxRatesRepo::new(pool),
        }
    }
}

#[async_trait]
impl FxRatesPort for FxRatesAdapter {
    async fn find_today(
        &self,
        quote_currency: &str,
    ) -> Result<Option<fx_rates_repo::FxRateRow>, sqlx::Error> {
        self.repo.find_today(quote_currency).await
    }
    async fn upsert(&self, row: &fx_rates_repo::NewFxRateRow<'_>) -> Result<(), sqlx::Error> {
        self.repo.upsert(row).await
    }
    async fn list_today(&self) -> Result<Vec<fx_rates_repo::FxRateRow>, sqlx::Error> {
        self.repo.list_today().await
    }
    async fn last_fetched(&self) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
        self.repo.last_fetched().await
    }
}

// ── Marketplace ports (delivery runs / vendors / riders / menu ops) ──

#[derive(Clone)]
pub struct DeliveryRunAdapter {
    repo: delivery_run_repo::DeliveryRunRepo,
    pool: PgPool,
}

impl DeliveryRunAdapter {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self {
            repo: delivery_run_repo::DeliveryRunRepo::new(pool.clone()),
            pool,
        }
    }

    const fn repo_pool(&self) -> &sqlx::PgPool {
        &self.pool
    }
}

#[async_trait]
impl DeliveryRunPort for DeliveryRunAdapter {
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
    > {
        self.repo
            .create_run(rider_profile_id, vehicle_note, stops)
            .await
    }
    async fn get_run(
        &self,
        id: Uuid,
    ) -> Result<Option<delivery_run_repo::DeliveryRun>, sqlx::Error> {
        self.repo.get_run(id).await
    }
    async fn runs_for_rider(
        &self,
        rider_profile_id: Uuid,
        active_only: bool,
    ) -> Result<Vec<delivery_run_repo::DeliveryRun>, sqlx::Error> {
        self.repo
            .runs_for_rider(rider_profile_id, active_only)
            .await
    }
    async fn active_runs(&self) -> Result<Vec<delivery_run_repo::DeliveryRun>, sqlx::Error> {
        self.repo.active_runs().await
    }
    async fn run_stops(
        &self,
        run_id: Uuid,
    ) -> Result<Vec<delivery_run_repo::RunStop>, sqlx::Error> {
        self.repo.run_stops(run_id).await
    }
    async fn get_stop(
        &self,
        stop_id: Uuid,
    ) -> Result<Option<delivery_run_repo::RunStop>, sqlx::Error> {
        self.repo.get_stop(stop_id).await
    }
    async fn start_run(&self, run_id: Uuid, rider_profile_id: Uuid) -> Result<bool, sqlx::Error> {
        self.repo.start_run(run_id, rider_profile_id).await
    }
    async fn collect_pickup(
        &self,
        stop_id: Uuid,
        rider_profile_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        self.repo.collect_pickup(stop_id, rider_profile_id).await
    }
    async fn drop_order(
        &self,
        stop_id: Uuid,
        rider_profile_id: Uuid,
        code_hash: &str,
        code_expires_at: chrono::DateTime<chrono::Utc>,
        door_label: Option<&str>,
    ) -> Result<(bool, Option<Uuid>), sqlx::Error> {
        self.repo
            .drop_order(
                stop_id,
                rider_profile_id,
                code_hash,
                code_expires_at,
                door_label,
            )
            .await
    }
    async fn maybe_advance_to_in_transit(&self, run_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.maybe_advance_to_in_transit(run_id).await
    }
    async fn reorder_pending_stops(
        &self,
        run_id: Uuid,
        ordered_ids: &[Uuid],
    ) -> Result<Vec<delivery_run_repo::RunStop>, sqlx::Error> {
        self.repo.reorder_pending_stops(run_id, ordered_ids).await
    }
    async fn complete_run(
        &self,
        run_id: Uuid,
        rider_profile_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        self.repo.complete_run(run_id, rider_profile_id).await
    }
    async fn stop_email_context(
        &self,
        stop_id: Uuid,
    ) -> Result<Option<(String, String, String, serde_json::Value, String)>, sqlx::Error> {
        self.repo.stop_email_context(stop_id).await
    }
    async fn active_locker_sites(&self) -> Result<Vec<delivery_run_repo::LockerSite>, sqlx::Error> {
        self.repo.active_locker_sites().await
    }
    async fn all_locker_sites(&self) -> Result<Vec<delivery_run_repo::LockerSite>, sqlx::Error> {
        sqlx::query_as::<_, delivery_run_repo::LockerSite>(
            "SELECT id, name, slug, address, lat, lng, hours, instructions, status
             FROM locker_sites ORDER BY name ASC",
        )
        .fetch_all(self.repo_pool())
        .await
    }
    async fn create_locker_site(
        &self,
        name: &str,
        slug: &str,
        address: Option<serde_json::Value>,
        lat: Option<f64>,
        lng: Option<f64>,
        hours: Option<serde_json::Value>,
        instructions: Option<&str>,
    ) -> Result<delivery_run_repo::LockerSite, sqlx::Error> {
        sqlx::query_as::<_, delivery_run_repo::LockerSite>(
            "INSERT INTO locker_sites (id, name, slug, address, lat, lng, hours, instructions)
             VALUES ($1, $2, $3, COALESCE($4, '{}'::jsonb), $5, $6, COALESCE($7, '{}'::jsonb), $8)
             RETURNING id, name, slug, address, lat, lng, hours, instructions, status",
        )
        .bind(Uuid::now_v7())
        .bind(name)
        .bind(slug)
        .bind(address)
        .bind(lat)
        .bind(lng)
        .bind(hours)
        .bind(instructions)
        .fetch_one(self.repo_pool())
        .await
    }
    async fn available_orders(&self) -> Result<Vec<serde_json::Value>, sqlx::Error> {
        let rows: Vec<(
            Uuid,
            String,
            String,
            Option<String>,
            Option<String>,
            rust_decimal::Decimal,
            Option<String>,
        )> = sqlx::query_as(
            r"SELECT o.id, o.order_number, o.first_name, LEFT(o.last_name, 1), o.status::text,
                         o.total, v.name
                    FROM orders o
                    LEFT JOIN vendors v ON v.id = o.vendor_id
                    LEFT JOIN LATERAL (
                         SELECT s.run_id FROM delivery_run_stops s
                          WHERE s.order_id = o.id AND s.kind = 'pickup'
                            AND s.status IN ('pending', 'collected') LIMIT 1
                    ) active ON true
                   WHERE o.fulfilment_method = 'locker'
                     AND o.status IN ('paid', 'processing')
                     AND o.locker_site_id IS NOT NULL
                     AND active.run_id IS NULL
                   ORDER BY o.created_at ASC
                   LIMIT 100",
        )
        .fetch_all(self.repo_pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, num, first, last_initial, status, total, vendor)| {
                serde_json::json!({
                    "id": id, "order_number": num,
                    "buyer": format!("{first} {}.", last_initial.unwrap_or_default()),
                    "status": status, "total": total, "vendor": vendor,
                })
            })
            .collect())
    }
}

#[derive(Clone)]
pub struct VendorAdapter {
    repo: vendor_repo::VendorRepo,
}

impl VendorAdapter {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: vendor_repo::VendorRepo::new(pool),
        }
    }
}

#[async_trait]
impl VendorPort for VendorAdapter {
    async fn list(
        &self,
        status: Option<&str>,
    ) -> Result<Vec<vendor_repo::VendorSummary>, sqlx::Error> {
        self.repo.list(status).await
    }
    async fn list_paginated(
        &self,
        status: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<vendor_repo::VendorSummary>, i64), sqlx::Error> {
        self.repo.list_paginated(status, limit, offset).await
    }
    async fn get(&self, id: Uuid) -> Result<Option<vendor_repo::VendorRow>, sqlx::Error> {
        self.repo.get(id).await
    }
    async fn by_slug(&self, slug: &str) -> Result<Option<vendor_repo::VendorRow>, sqlx::Error> {
        self.repo.by_slug(slug).await
    }
    async fn create(
        &self,
        body: &vendor_repo::CreateVendor,
    ) -> Result<vendor_repo::VendorRow, sqlx::Error> {
        self.repo.create(body).await
    }
    async fn update(
        &self,
        id: Uuid,
        body: &vendor_repo::UpdateVendor,
    ) -> Result<vendor_repo::VendorRow, sqlx::Error> {
        self.repo.update(id, body).await
    }
    async fn commission_context(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, rust_decimal::Decimal, rust_decimal::Decimal)>, sqlx::Error> {
        self.repo.commission_context(order_id).await
    }
}

#[derive(Clone)]
pub struct RiderProfileAdapter {
    repo: rider_repo::RiderProfileRepo,
}

impl RiderProfileAdapter {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: rider_repo::RiderProfileRepo::new(pool),
        }
    }
}

#[async_trait]
impl RiderProfilePort for RiderProfileAdapter {
    async fn upsert(
        &self,
        user_id: Uuid,
        name: &str,
        phone: Option<&str>,
        vehicle_type: Option<&str>,
        zone_id: Option<Uuid>,
    ) -> Result<rider_repo::RiderProfile, sqlx::Error> {
        self.repo
            .upsert(user_id, name, phone, vehicle_type, zone_id)
            .await
    }
    async fn get_by_user_id(
        &self,
        user_id: Uuid,
    ) -> Result<Option<rider_repo::RiderProfile>, sqlx::Error> {
        self.repo.get_by_user_id(user_id).await
    }
    async fn get(&self, id: Uuid) -> Result<Option<rider_repo::RiderProfile>, sqlx::Error> {
        self.repo.get(id).await
    }
    async fn list(&self) -> Result<Vec<rider_repo::RiderProfile>, sqlx::Error> {
        self.repo.list().await
    }
    async fn set_active(&self, id: Uuid, active: bool) -> Result<u64, sqlx::Error> {
        self.repo.set_active(id, active).await
    }
    async fn set_status(&self, id: Uuid, status: &str) -> Result<u64, sqlx::Error> {
        self.repo.set_status(id, status).await
    }
}

#[derive(Clone)]
pub struct MenuItemOpsAdapter {
    repo: menu_item_ops_repo::MenuItemOpsRepo,
}

impl MenuItemOpsAdapter {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self {
            repo: menu_item_ops_repo::MenuItemOpsRepo::new(pool),
        }
    }
}

#[async_trait]
impl MenuItemOpsPort for MenuItemOpsAdapter {
    async fn fetch_many(
        &self,
        variant_ids: &[Uuid],
    ) -> Result<Vec<menu_item_ops_repo::MenuItemOpsRow>, sqlx::Error> {
        self.repo.fetch_many(variant_ids).await
    }
    async fn mark_sold_out(
        &self,
        variant_id: Uuid,
        until: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<(), sqlx::Error> {
        self.repo.mark_sold_out(variant_id, until).await
    }
    async fn revive(&self, variant_id: Uuid) -> Result<(), sqlx::Error> {
        self.repo.revive(variant_id).await
    }
    async fn set_ops(
        &self,
        variant_id: Uuid,
        prep_minutes: i32,
        daypart_start: Option<chrono::NaiveTime>,
        daypart_end: Option<chrono::NaiveTime>,
        days: Vec<i32>,
    ) -> Result<(), sqlx::Error> {
        self.repo
            .set_ops(variant_id, prep_minutes, daypart_start, daypart_end, days)
            .await
    }
}
