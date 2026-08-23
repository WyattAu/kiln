//! Repository for the `promo_codes` + `promo_code_usages` tables.
//!
//! Supports the full coupon/promo-code lifecycle:
//! - Admin CRUD over `promo_codes` rows.
//! - Usage tracking via `promo_code_usages` (one row per order).
//! - Validation queries used by [`validate_promo`] and the public
//!   `POST /api/v1/orders/validate-promo` endpoint.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `promo_codes` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PromoCodeRow {
    pub id: Uuid,
    pub code: String,
    pub description: Option<String>,
    pub discount_type: String,
    pub discount_value: Decimal,
    pub min_order_amount: Decimal,
    pub max_discount_amount: Option<Decimal>,
    pub max_uses: Option<i32>,
    pub max_uses_per_customer: i32,
    pub valid_from: DateTime<Utc>,
    pub valid_until: Option<DateTime<Utc>>,
    pub is_active: bool,
    pub applicable_category: Option<String>,
    pub target_sku: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Database row for the `promo_code_usages` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PromoCodeUsage {
    pub id: Uuid,
    pub promo_code_id: Uuid,
    pub order_id: Uuid,
    pub user_email: String,
    pub discount_applied: Decimal,
    pub used_at: DateTime<Utc>,
}

/// Input for creating a new promo code.
#[derive(Debug, Deserialize)]
pub struct CreatePromoCode {
    pub code: String,
    pub description: Option<String>,
    pub discount_type: String,
    pub discount_value: Decimal,
    #[serde(default)]
    pub min_order_amount: Option<Decimal>,
    pub max_discount_amount: Option<Decimal>,
    pub max_uses: Option<i32>,
    #[serde(default)]
    pub max_uses_per_customer: Option<i32>,
    #[serde(default)]
    pub valid_from: Option<DateTime<Utc>>,
    pub valid_until: Option<DateTime<Utc>>,
    #[serde(default = "default_true")]
    pub is_active: bool,
    pub applicable_category: Option<String>,
    #[serde(default)]
    pub target_sku: Option<String>,
}

/// Input for updating an existing promo code. All fields optional.
#[derive(Debug, Deserialize, Default)]
pub struct UpdatePromoCode {
    pub description: Option<String>,
    pub discount_type: Option<String>,
    pub discount_value: Option<Decimal>,
    pub min_order_amount: Option<Decimal>,
    pub max_discount_amount: Option<Decimal>,
    pub max_uses: Option<i32>,
    pub max_uses_per_customer: Option<i32>,
    pub valid_from: Option<DateTime<Utc>>,
    pub valid_until: Option<DateTime<Utc>>,
    pub is_active: Option<bool>,
    pub applicable_category: Option<String>,
    pub target_sku: Option<String>,
}

/// Column list shared by INSERT RETURNING and every SELECT so the row
/// shape stays in sync.
const PROMO_COLUMNS: &str = r"id, code, description, discount_type, discount_value,
       min_order_amount, max_discount_amount, max_uses, max_uses_per_customer,
       valid_from, valid_until, is_active, applicable_category, target_sku,
       created_at, updated_at";

/// Same shape as [`PROMO_COLUMNS`] but table-qualified for queries that JOIN
/// `promo_codes` against another table (e.g. `orders`) — an unqualified `id`
/// is ambiguous there and fails at parse time with `42702`.
const PROMO_COLUMNS_QUALIFIED: &str = r"p.id, p.code, p.description, p.discount_type, p.discount_value,
       p.min_order_amount, p.max_discount_amount, p.max_uses, p.max_uses_per_customer,
       p.valid_from, p.valid_until, p.is_active, p.applicable_category, p.target_sku,
       p.created_at, p.updated_at";

const fn default_true() -> bool {
    true
}

fn normalize_code(code: &str) -> String {
    code.trim().to_uppercase()
}

/// Repository for promo-code database operations.
#[derive(Clone)]
pub struct PromoRepo {
    pool: PgPool,
}

impl PromoRepo {
    /// Create a new promo repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create a new promo code.
    pub async fn create(&self, input: CreatePromoCode) -> Result<PromoCodeRow, sqlx::Error> {
        let code = normalize_code(&input.code);
        let valid_from = input.valid_from.unwrap_or_else(Utc::now);
        let max_uses_per_customer = input.max_uses_per_customer.unwrap_or(1);
        let min_order_amount = input.min_order_amount.unwrap_or(Decimal::ZERO);

        let query = format!(
            r"INSERT INTO promo_codes
                  (code, description, discount_type, discount_value, min_order_amount,
                   max_discount_amount, max_uses, max_uses_per_customer, valid_from,
                   valid_until, is_active, applicable_category, target_sku)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
               RETURNING {PROMO_COLUMNS}"
        );
        sqlx::query_as::<_, PromoCodeRow>(&query)
            .bind(code)
            .bind(input.description)
            .bind(input.discount_type)
            .bind(input.discount_value)
            .bind(min_order_amount)
            .bind(input.max_discount_amount)
            .bind(input.max_uses)
            .bind(max_uses_per_customer)
            .bind(valid_from)
            .bind(input.valid_until)
            .bind(input.is_active)
            .bind(input.applicable_category)
            .bind(input.target_sku)
            .fetch_one(&self.pool)
            .await
    }

    /// Find an active promo code by its (case-insensitive) code string.
    pub async fn find_by_code(&self, code: &str) -> Result<Option<PromoCodeRow>, sqlx::Error> {
        // Case-insensitive match: classic promo codes are stored uppercase,
        // but customer-referral codes (`r1_…`) are URL-safe Base64 — case-
        // SENSITIVE by construction. UPPER()=UPPER() satisfies both without
        // destroying the referral codes' mixed case.
        let query = format!(
            r"SELECT {PROMO_COLUMNS}
               FROM promo_codes
               WHERE UPPER(code) = UPPER($1)"
        );
        sqlx::query_as::<_, PromoCodeRow>(&query)
            .bind(code.trim())
            .fetch_optional(&self.pool)
            .await
    }

    /// Find a promo code by its primary key.
    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<PromoCodeRow>, sqlx::Error> {
        let query = format!(r"SELECT {PROMO_COLUMNS} FROM promo_codes WHERE id = $1");
        sqlx::query_as::<_, PromoCodeRow>(&query)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Find the recovery promo attached to an order by its code.
    ///
    /// One JOIN instead of the route doing `get_abandoned_promo_id` +
    /// `find_by_code` + an id comparison: returns `Some` only when the order
    /// has a recovery promo attached AND `code` matches it. `None` covers
    /// both "no code attached" and "this code is not the order's code".
    pub async fn find_attached_recovery_promo(
        &self,
        order_id: Uuid,
        code: &str,
    ) -> Result<Option<PromoCodeRow>, sqlx::Error> {
        let query = format!(
            r"SELECT {PROMO_COLUMNS_QUALIFIED}
               FROM promo_codes p
               JOIN orders o ON o.abandoned_cart_promo_code_id = p.id
              WHERE o.id = $1 AND UPPER(p.code) = UPPER($2)"
        );
        sqlx::query_as::<_, PromoCodeRow>(&query)
            .bind(order_id)
            .bind(code)
            .fetch_optional(&self.pool)
            .await
    }

    /// Find the recovery promo attached to an order, if any.
    ///
    /// Merges the order-detail route's `get_abandoned_promo_id` + `find_by_id`
    /// pair into a single query on the order-detail hot path.
    pub async fn find_recovery_promo_for_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<PromoCodeRow>, sqlx::Error> {
        let query = format!(
            r"SELECT {PROMO_COLUMNS_QUALIFIED}
               FROM promo_codes p
               JOIN orders o ON o.abandoned_cart_promo_code_id = p.id
              WHERE o.id = $1"
        );
        sqlx::query_as::<_, PromoCodeRow>(&query)
            .bind(order_id)
            .fetch_optional(&self.pool)
            .await
    }

    /// List currently-active (and within validity window) promo codes with pagination.
    pub async fn list_active(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<PromoCodeRow>, i64), sqlx::Error> {
        let offset = (page - 1).max(0) * limit;
        let query = format!(
            r"SELECT {PROMO_COLUMNS}
               FROM promo_codes
               WHERE is_active = true
                 AND (valid_until IS NULL OR valid_until > NOW())
               ORDER BY created_at DESC
               LIMIT $1 OFFSET $2"
        );
        let rows = sqlx::query_as::<_, PromoCodeRow>(&query)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;

        let count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM promo_codes
             WHERE is_active = true AND (valid_until IS NULL OR valid_until > NOW())",
        )
        .fetch_one(&self.pool)
        .await?;

        Ok((rows, count.0))
    }

    /// List all promo codes (active + inactive) with pagination.
    pub async fn list_all(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<PromoCodeRow>, i64), sqlx::Error> {
        let offset = (page - 1).max(0) * limit;
        let query = format!(
            r"SELECT {PROMO_COLUMNS}
               FROM promo_codes
               ORDER BY is_active DESC, created_at DESC
               LIMIT $1 OFFSET $2"
        );
        let rows = sqlx::query_as::<_, PromoCodeRow>(&query)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;

        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM promo_codes")
            .fetch_one(&self.pool)
            .await?;

        Ok((rows, count.0))
    }

    /// Update an existing promo code. Returns the updated row.
    pub async fn update(
        &self,
        id: Uuid,
        input: UpdatePromoCode,
    ) -> Result<PromoCodeRow, sqlx::Error> {
        let query = format!(
            r"UPDATE promo_codes SET
                  description              = COALESCE($2, description),
                  discount_type            = COALESCE($3, discount_type),
                  discount_value           = COALESCE($4, discount_value),
                  min_order_amount         = COALESCE($5, min_order_amount),
                  max_discount_amount      = COALESCE($6, max_discount_amount),
                  max_uses                 = COALESCE($7, max_uses),
                  max_uses_per_customer    = COALESCE($8, max_uses_per_customer),
                  valid_from               = COALESCE($9, valid_from),
                  valid_until              = COALESCE($10, valid_until),
                  is_active                = COALESCE($11, is_active),
                  applicable_category      = COALESCE($12, applicable_category),
                  target_sku               = COALESCE($13, target_sku),
                  updated_at               = NOW()
               WHERE id = $1
               RETURNING {PROMO_COLUMNS}"
        );
        sqlx::query_as::<_, PromoCodeRow>(&query)
            .bind(id)
            .bind(input.description)
            .bind(input.discount_type)
            .bind(input.discount_value)
            .bind(input.min_order_amount)
            .bind(input.max_discount_amount)
            .bind(input.max_uses)
            .bind(input.max_uses_per_customer)
            .bind(input.valid_from)
            .bind(input.valid_until)
            .bind(input.is_active)
            .bind(input.applicable_category)
            .bind(input.target_sku)
            .fetch_one(&self.pool)
            .await
    }

    /// Deactivate (soft-delete) a promo code. Returns `true` if a row was updated.
    pub async fn deactivate(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE promo_codes SET is_active = false, updated_at = NOW() WHERE id = $1",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Record a usage of a promo code against an order.
    pub async fn record_usage(
        &self,
        promo_code_id: Uuid,
        order_id: Uuid,
        user_email: &str,
        discount_applied: Decimal,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"INSERT INTO promo_code_usages
                  (promo_code_id, order_id, user_email, discount_applied)
               VALUES ($1, $2, $3, $4)",
        )
        .bind(promo_code_id)
        .bind(order_id)
        .bind(user_email)
        .bind(discount_applied)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Count the total number of times a promo code has been used.
    pub async fn count_uses(&self, promo_code_id: Uuid) -> Result<i64, sqlx::Error> {
        let (count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM promo_code_usages WHERE promo_code_id = $1")
                .bind(promo_code_id)
                .fetch_one(&self.pool)
                .await?;
        Ok(count)
    }

    /// Count the number of times a specific customer (email) has used a promo code.
    pub async fn count_uses_by_email(
        &self,
        promo_code_id: Uuid,
        email: &str,
    ) -> Result<i64, sqlx::Error> {
        let (count,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM promo_code_usages
             WHERE promo_code_id = $1 AND user_email = $2",
        )
        .bind(promo_code_id)
        .bind(email)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }
}

// ── Validation logic ────────────────────────────────────────────────

/// Result of validating a promo code against an order context.
#[derive(Debug, Clone)]
pub struct PromoValidation {
    /// Whether the code may be applied.
    pub valid: bool,
    /// Human-readable reason when `valid` is false.
    pub error: Option<String>,
    /// The monetary discount to subtract from the subtotal.
    pub discount_amount: Decimal,
    /// Whether the code grants free shipping.
    pub free_shipping: bool,
    /// Optional error code for programmatic handling by callers.
    pub error_code: Option<String>,
    /// Product name of the free-gift target item (for error messages).
    pub gift_product_name: Option<String>,
    /// Variant name of the free-gift target item (for error messages).
    pub gift_variant_name: Option<String>,
    /// SKU of the free-gift target item (for error messages).
    pub gift_sku: Option<String>,
    /// Variant ID of the free-gift target item (for add-to-cart CTAs).
    pub gift_variant_id: Option<Uuid>,
    /// Unit price of the free-gift target item (for add-to-cart CTAs).
    pub gift_price: Option<Decimal>,
}

impl PromoValidation {
    /// Build an invalid result with the given reason.
    pub fn invalid(reason: impl Into<String>) -> Self {
        Self {
            valid: false,
            error: Some(reason.into()),
            discount_amount: Decimal::ZERO,
            free_shipping: false,
            error_code: None,
            gift_product_name: None,
            gift_variant_name: None,
            gift_sku: None,
            gift_variant_id: None,
            gift_price: None,
        }
    }

    /// Build a valid result with the computed discount.
    pub const fn valid(discount_amount: Decimal, free_shipping: bool) -> Self {
        Self {
            valid: true,
            error: None,
            discount_amount,
            free_shipping,
            error_code: None,
            gift_product_name: None,
            gift_variant_name: None,
            gift_sku: None,
            gift_variant_id: None,
            gift_price: None,
        }
    }

    /// Build an invalid free-gift result with structured metadata.
    pub fn invalid_free_gift(
        reason: impl Into<String>,
        error_code: impl Into<String>,
        product_name: Option<String>,
        variant_name: Option<String>,
        sku: Option<String>,
        variant_id: Option<Uuid>,
        price: Option<Decimal>,
    ) -> Self {
        Self {
            valid: false,
            error: Some(reason.into()),
            discount_amount: Decimal::ZERO,
            free_shipping: false,
            error_code: Some(error_code.into()),
            gift_product_name: product_name,
            gift_variant_name: variant_name,
            gift_sku: sku,
            gift_variant_id: variant_id,
            gift_price: price,
        }
    }
}

/// Validate a promo code against an order context and compute its discount.
///
/// Encapsulates every business rule (active, date window, usage caps,
/// minimum spend, category restriction, discount-type math) so the HTTP
/// layer and any future call-site share one source of truth.
///
/// For `free_gift` promos, `target_sku_price` must contain the unit price of
/// the target item found in the cart. If `None`, the target item is missing.
/// `gift_names` provides human-readable product/variant/SKU names, the
/// variant ID, and the unit price for add-to-cart CTAs.
#[allow(clippy::too_many_arguments)]
pub fn validate_promo(
    code: &PromoCodeRow,
    order_subtotal: Decimal,
    _shipping_cost: Decimal,
    total_uses: i64,
    customer_uses: i64,
    order_category: Option<&str>,
    target_sku_price: Option<Decimal>,
    gift_names: Option<(String, String, String, Uuid, Decimal)>,
) -> PromoValidation {
    if !code.is_active {
        return PromoValidation::invalid("Promo code is no longer active");
    }

    let now = Utc::now();
    if now < code.valid_from {
        return PromoValidation::invalid("Promo code is not yet valid");
    }
    if let Some(until) = code.valid_until
        && now > until
    {
        return PromoValidation::invalid("Promo code has expired");
    }

    if let Some(max) = code.max_uses
        && total_uses >= i64::from(max)
    {
        return PromoValidation::invalid("Promo code usage limit reached");
    }

    if customer_uses >= i64::from(code.max_uses_per_customer) {
        return PromoValidation::invalid("Promo code usage limit reached for this customer");
    }

    if let (Some(category), Some(required)) = (order_category, code.applicable_category.as_deref())
        && category != required
    {
        return PromoValidation::invalid("Promo code is not valid for this category");
    }

    match code.discount_type.as_str() {
        "percentage" => apply_percentage_discount(code, order_subtotal),
        "fixed_amount" => apply_fixed_discount(code, order_subtotal),
        "free_shipping" => apply_free_shipping(code, order_subtotal),
        "free_gift" => apply_free_gift(code, order_subtotal, target_sku_price, gift_names),
        other => PromoValidation::invalid(format!("Unknown discount type: {other}")),
    }
}

/// Validate the recovery promo minted for an abandoned order.
///
/// Single source of truth shared by the abandoned-cart worker (which renders
/// the "store credit" amount into the email) and the redeem route (which
/// applies the same amount to the order). Both call sites pass the same
/// inputs, so the amount shown in the email is identical to the amount
/// applied at redemption — no drift by construction.
///
/// `total_uses`/`customer_uses` are always zero here because the promo is
/// single-use (`max_uses = 1`) and minting never records a usage row; only
/// redemption does (and redemption is guarded by `UNIQUE(order_id)`).
#[must_use]
pub fn validate_recovery_promo(
    code: &PromoCodeRow,
    order_subtotal: Decimal,
    shipping_cost: Decimal,
) -> PromoValidation {
    validate_promo(code, order_subtotal, shipping_cost, 0, 0, None, None, None)
}

/// Discount → display-currency "store credit" amount at the locked FX rate.
///
/// Mirrors how `display_total` is derived at order creation: GBP amount ×
/// locked rate, rounded to 2dp. Shared by the abandoned-cart worker (email
/// figure) and the redeem route (applied amount) so they can never drift.
#[must_use]
pub fn recovery_credit_amount(discount_gbp: Decimal, fx_rate_locked: Decimal) -> Decimal {
    (discount_gbp * fx_rate_locked).round_dp(2)
}

fn apply_percentage_discount(code: &PromoCodeRow, order_subtotal: Decimal) -> PromoValidation {
    if order_subtotal < code.min_order_amount {
        return PromoValidation::invalid(format!(
            "Minimum order amount of {} not met",
            code.min_order_amount
        ));
    }
    if code.discount_value < Decimal::ZERO || code.discount_value > Decimal::new(100, 0) {
        return PromoValidation::invalid("Invalid percentage discount");
    }
    let mut discount = order_subtotal * code.discount_value / Decimal::new(100, 0);
    if let Some(cap) = code.max_discount_amount
        && discount > cap
    {
        discount = cap;
    }
    if discount > order_subtotal {
        discount = order_subtotal;
    }
    PromoValidation::valid(discount, false)
}

fn apply_fixed_discount(code: &PromoCodeRow, order_subtotal: Decimal) -> PromoValidation {
    if order_subtotal < code.min_order_amount {
        return PromoValidation::invalid(format!(
            "Minimum order amount of {} not met",
            code.min_order_amount
        ));
    }
    let mut discount = code.discount_value;
    if discount > order_subtotal {
        discount = order_subtotal;
    }
    PromoValidation::valid(discount, false)
}

fn apply_free_shipping(code: &PromoCodeRow, order_subtotal: Decimal) -> PromoValidation {
    if order_subtotal < code.min_order_amount {
        return PromoValidation::invalid(format!(
            "Minimum order amount of {} not met",
            code.min_order_amount
        ));
    }
    PromoValidation::valid(Decimal::ZERO, true)
}

fn apply_free_gift(
    code: &PromoCodeRow,
    order_subtotal: Decimal,
    target_sku_price: Option<Decimal>,
    gift_names: Option<(String, String, String, Uuid, Decimal)>,
) -> PromoValidation {
    let Some((product_name, variant_name, sku, variant_id, unit_price)) = gift_names else {
        return PromoValidation::invalid("Free gift promo is missing product information");
    };
    let Some(target_price) = target_sku_price else {
        return PromoValidation::invalid_free_gift(
            format!("Add {product_name} {variant_name} to your cart to use this code"),
            "missing_free_gift",
            Some(product_name),
            Some(variant_name),
            Some(sku),
            Some(variant_id),
            Some(unit_price),
        );
    };
    if order_subtotal < code.min_order_amount {
        return PromoValidation::invalid_free_gift(
            format!(
                "Order subtotal must be at least {} to use this code",
                code.min_order_amount
            ),
            "subtotal_too_low",
            Some(product_name),
            Some(variant_name),
            Some(sku),
            Some(variant_id),
            Some(unit_price),
        );
    }
    // Cap the discount at one unit of the target item.
    PromoValidation::valid(target_price.min(order_subtotal), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use rust_decimal::Decimal;

    fn pct(value: i64) -> Decimal {
        Decimal::new(value, 0)
    }

    fn make_code(
        discount_type: &str,
        discount_value: Decimal,
        max_uses: Option<i32>,
        max_uses_per_customer: i32,
        min_order: Decimal,
        max_discount: Option<Decimal>,
        category: Option<&str>,
    ) -> PromoCodeRow {
        make_code_with_target_sku(
            discount_type,
            discount_value,
            max_uses,
            max_uses_per_customer,
            min_order,
            max_discount,
            category,
            None,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "test helper mirrors PromoCodeRow fields 1:1"
    )]
    fn make_code_with_target_sku(
        discount_type: &str,
        discount_value: Decimal,
        max_uses: Option<i32>,
        max_uses_per_customer: i32,
        min_order: Decimal,
        max_discount: Option<Decimal>,
        category: Option<&str>,
        target_sku: Option<&str>,
    ) -> PromoCodeRow {
        PromoCodeRow {
            id: Uuid::new_v4(),
            code: "SAVE10".into(),
            description: None,
            discount_type: discount_type.into(),
            discount_value,
            min_order_amount: min_order,
            max_discount_amount: max_discount,
            max_uses,
            max_uses_per_customer,
            valid_from: Utc::now() - Duration::days(1),
            valid_until: None,
            is_active: true,
            applicable_category: category.map(str::to_string),
            target_sku: target_sku.map(str::to_string),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn percentage_discount_basic() {
        let code = make_code("percentage", pct(10), None, 1, Decimal::ZERO, None, None);
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            None,
            None,
        );
        assert!(v.valid);
        assert_eq!(v.discount_amount, Decimal::new(100, 2));
        assert!(!v.free_shipping);
    }

    #[test]
    fn percentage_discount_capped() {
        let code = make_code(
            "percentage",
            pct(50),
            None,
            1,
            Decimal::ZERO,
            Some(Decimal::new(200, 2)),
            None,
        );
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            None,
            None,
        );
        assert!(v.valid);
        assert_eq!(v.discount_amount, Decimal::new(200, 2));
    }

    #[test]
    fn fixed_amount_discount() {
        let code = make_code(
            "fixed_amount",
            Decimal::new(500, 2),
            None,
            1,
            Decimal::ZERO,
            None,
            None,
        );
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            None,
            None,
        );
        assert!(v.valid);
        assert_eq!(v.discount_amount, Decimal::new(500, 2));
    }

    #[test]
    fn fixed_amount_capped_at_subtotal() {
        let code = make_code(
            "fixed_amount",
            Decimal::new(5000, 2),
            None,
            1,
            Decimal::ZERO,
            None,
            None,
        );
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            None,
            None,
        );
        assert!(v.valid);
        assert_eq!(v.discount_amount, Decimal::new(1000, 2));
    }

    #[test]
    fn free_shipping_type() {
        let code = make_code(
            "free_shipping",
            Decimal::ZERO,
            None,
            1,
            Decimal::ZERO,
            None,
            None,
        );
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::new(499, 2),
            0,
            0,
            None,
            None,
            None,
        );
        assert!(v.valid);
        assert!(v.free_shipping);
        assert_eq!(v.discount_amount, Decimal::ZERO);
    }

    #[test]
    fn rejects_inactive() {
        let mut code = make_code("percentage", pct(10), None, 1, Decimal::ZERO, None, None);
        code.is_active = false;
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            None,
            None,
        );
        assert!(!v.valid);
    }

    #[test]
    fn rejects_expired() {
        let mut code = make_code("percentage", pct(10), None, 1, Decimal::ZERO, None, None);
        code.valid_until = Some(Utc::now() - Duration::hours(1));
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            None,
            None,
        );
        assert!(!v.valid);
    }

    #[test]
    fn rejects_not_yet_valid() {
        let mut code = make_code("percentage", pct(10), None, 1, Decimal::ZERO, None, None);
        code.valid_from = Utc::now() + Duration::days(1);
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            None,
            None,
        );
        assert!(!v.valid);
    }

    #[test]
    fn rejects_total_uses_exceeded() {
        let code = make_code(
            "percentage",
            pct(10),
            Some(100),
            1,
            Decimal::ZERO,
            None,
            None,
        );
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            100,
            0,
            None,
            None,
            None,
        );
        assert!(!v.valid);
    }

    #[test]
    fn rejects_per_customer_exceeded() {
        let code = make_code("percentage", pct(10), None, 1, Decimal::ZERO, None, None);
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            1,
            None,
            None,
            None,
        );
        assert!(!v.valid);
    }

    #[test]
    fn rejects_below_min_order() {
        let code = make_code(
            "percentage",
            pct(10),
            None,
            1,
            Decimal::new(5000, 2),
            None,
            None,
        );
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            None,
            None,
        );
        assert!(!v.valid);
    }

    #[test]
    fn rejects_category_mismatch() {
        let code = make_code(
            "percentage",
            pct(10),
            None,
            1,
            Decimal::ZERO,
            None,
            Some("peptides"),
        );
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            0,
            Some("accessories"),
            None,
            None,
        );
        assert!(!v.valid);
    }

    #[test]
    fn category_match_passes() {
        let code = make_code(
            "percentage",
            pct(10),
            None,
            1,
            Decimal::ZERO,
            None,
            Some("peptides"),
        );
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            0,
            Some("peptides"),
            None,
            None,
        );
        assert!(v.valid);
    }

    #[test]
    fn unknown_discount_type_invalid() {
        let code = make_code("bogus", pct(10), None, 1, Decimal::ZERO, None, None);
        let v = validate_promo(
            &code,
            Decimal::new(1000, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            None,
            None,
        );
        assert!(!v.valid);
    }

    #[test]
    fn normalize_code_uppercases() {
        assert_eq!(normalize_code(" save10 "), "SAVE10");
        assert_eq!(normalize_code("WELCOME"), "WELCOME");
    }

    #[test]
    fn promo_validation_invalid_helper() {
        let v = PromoValidation::invalid("nope");
        assert!(!v.valid);
        assert_eq!(v.error.as_deref(), Some("nope"));
    }

    #[test]
    fn promo_validation_valid_helper() {
        let v = PromoValidation::valid(Decimal::new(5, 0), true);
        assert!(v.valid);
        assert!(v.free_shipping);
        assert_eq!(v.discount_amount, Decimal::new(5, 0));
    }

    #[test]
    fn free_gift_missing_target_item() {
        let code = make_code_with_target_sku(
            "free_gift",
            Decimal::ZERO,
            None,
            1,
            Decimal::new(1000, 2),
            None,
            None,
            Some("WATER-10ML"),
        );
        let v = validate_promo(
            &code,
            Decimal::new(1200, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            None,
            Some((
                "Bacteriostatic Water".to_string(),
                "10ml".to_string(),
                "WATER-10ML".to_string(),
                Uuid::new_v4(),
                Decimal::new(300, 2),
            )),
        );
        assert!(!v.valid);
        assert_eq!(v.error_code.as_deref(), Some("missing_free_gift"));
        assert!(v.error.as_deref().unwrap().contains("Bacteriostatic Water"));
    }

    #[test]
    fn free_gift_subtotal_too_low() {
        let code = make_code_with_target_sku(
            "free_gift",
            Decimal::ZERO,
            None,
            1,
            Decimal::new(1000, 2),
            None,
            None,
            Some("WATER-10ML"),
        );
        let v = validate_promo(
            &code,
            Decimal::new(900, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            Some(Decimal::new(300, 2)),
            Some((
                "Bacteriostatic Water".to_string(),
                "10ml".to_string(),
                "WATER-10ML".to_string(),
                Uuid::new_v4(),
                Decimal::new(300, 2),
            )),
        );
        assert!(!v.valid);
        assert_eq!(v.error_code.as_deref(), Some("subtotal_too_low"));
    }

    #[test]
    fn validate_recovery_promo_accepts_minted_promo() {
        // A freshly minted recovery promo (15%, single-use, no cap, no min)
        // must validate with zero uses.
        let code = make_code("percentage", pct(15), Some(1), 1, Decimal::ZERO, None, None);
        let v = validate_recovery_promo(&code, Decimal::new(10_000, 2), Decimal::ZERO);
        assert!(v.valid);
        assert_eq!(v.discount_amount, Decimal::new(1_500, 2));
        assert!(!v.free_shipping);
    }

    #[test]
    fn validate_recovery_promo_rejects_after_single_use() {
        // max_uses = 1: a second redemption (usage row already recorded) must
        // fail validation — the redeem route relies on this as a backstop.
        let code = make_code("percentage", pct(15), Some(1), 1, Decimal::ZERO, None, None);
        let v = validate_promo(
            &code,
            Decimal::new(10_000, 2),
            Decimal::ZERO,
            1,
            1,
            None,
            None,
            None,
        );
        assert!(!v.valid);
    }

    #[test]
    fn recovery_credit_amount_uses_locked_rate() {
        // £15.00 discount at a locked 141.918 SEK/GBP rate → 2128.77 SEK.
        assert_eq!(
            recovery_credit_amount(Decimal::new(1_500, 2), Decimal::new(141_918, 3)),
            Decimal::new(212_877, 2)
        );
    }

    #[test]
    fn recovery_credit_amount_rounds_to_2dp() {
        // Non-midpoint rounding is unambiguous across rounding strategies.
        assert_eq!(
            recovery_credit_amount(Decimal::new(10_004, 3), Decimal::ONE),
            Decimal::new(1_000, 2)
        );
        assert_eq!(
            recovery_credit_amount(Decimal::new(10_006, 3), Decimal::ONE),
            Decimal::new(1_001, 2)
        );
    }

    #[test]
    fn recovery_credit_amount_rounds_through_units() {
        // 10.00 × 1.0 → 10.00; ensures cross-unit multiplication keeps 2dp.
        assert_eq!(
            recovery_credit_amount(Decimal::new(1_000, 2), Decimal::new(1, 0)),
            Decimal::new(1_000, 2)
        );
    }

    #[test]
    fn free_gift_valid() {
        let code = make_code_with_target_sku(
            "free_gift",
            Decimal::ZERO,
            None,
            1,
            Decimal::new(1000, 2),
            None,
            None,
            Some("WATER-10ML"),
        );
        let v = validate_promo(
            &code,
            Decimal::new(1200, 2),
            Decimal::ZERO,
            0,
            0,
            None,
            Some(Decimal::new(300, 2)),
            Some((
                "Bacteriostatic Water".to_string(),
                "10ml".to_string(),
                "WATER-10ML".to_string(),
                Uuid::new_v4(),
                Decimal::new(300, 2),
            )),
        );
        assert!(v.valid);
        assert_eq!(v.discount_amount, Decimal::new(300, 2));
        assert!(!v.free_shipping);
    }
}
