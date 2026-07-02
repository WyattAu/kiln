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
}

/// Column list shared by INSERT RETURNING and every SELECT so the row
/// shape stays in sync.
const PROMO_COLUMNS: &str = r"id, code, description, discount_type, discount_value,
       min_order_amount, max_discount_amount, max_uses, max_uses_per_customer,
       valid_from, valid_until, is_active, applicable_category, created_at, updated_at";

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
                   valid_until, is_active, applicable_category)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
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
            .fetch_one(&self.pool)
            .await
    }

    /// Find an active promo code by its (case-insensitive) code string.
    pub async fn find_by_code(&self, code: &str) -> Result<Option<PromoCodeRow>, sqlx::Error> {
        let code = normalize_code(code);
        let query = format!(
            r"SELECT {PROMO_COLUMNS}
               FROM promo_codes
               WHERE code = $1"
        );
        sqlx::query_as::<_, PromoCodeRow>(&query)
            .bind(code)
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
}

impl PromoValidation {
    /// Build an invalid result with the given reason.
    pub fn invalid(reason: impl Into<String>) -> Self {
        Self {
            valid: false,
            error: Some(reason.into()),
            discount_amount: Decimal::ZERO,
            free_shipping: false,
        }
    }

    /// Build a valid result with the computed discount.
    pub const fn valid(discount_amount: Decimal, free_shipping: bool) -> Self {
        Self {
            valid: true,
            error: None,
            discount_amount,
            free_shipping,
        }
    }
}

/// Validate a promo code against an order context and compute its discount.
///
/// Encapsulates every business rule (active, date window, usage caps,
/// minimum spend, category restriction, discount-type math) so the HTTP
/// layer and any future call-site share one source of truth.
#[allow(clippy::too_many_arguments)]
pub fn validate_promo(
    code: &PromoCodeRow,
    order_subtotal: Decimal,
    shipping_cost: Decimal,
    total_uses: i64,
    customer_uses: i64,
    order_category: Option<&str>,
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

    if order_subtotal < code.min_order_amount {
        return PromoValidation::invalid(format!(
            "Minimum order amount of {} not met",
            code.min_order_amount
        ));
    }

    if let (Some(category), Some(required)) = (order_category, code.applicable_category.as_deref())
        && category != required
    {
        return PromoValidation::invalid("Promo code is not valid for this category");
    }

    match code.discount_type.as_str() {
        "percentage" => {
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
        "fixed_amount" => {
            let mut discount = code.discount_value;
            if discount > order_subtotal {
                discount = order_subtotal;
            }
            PromoValidation::valid(discount, false)
        }
        "free_shipping" => {
            // Value is ignored; the shipping cost itself is the discount.
            let _ = shipping_cost;
            PromoValidation::valid(Decimal::ZERO, true)
        }
        other => PromoValidation::invalid(format!("Unknown discount type: {other}")),
    }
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
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn percentage_discount_basic() {
        let code = make_code("percentage", pct(10), None, 1, Decimal::ZERO, None, None);
        let v = validate_promo(&code, Decimal::new(1000, 2), Decimal::ZERO, 0, 0, None);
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
        let v = validate_promo(&code, Decimal::new(1000, 2), Decimal::ZERO, 0, 0, None);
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
        let v = validate_promo(&code, Decimal::new(1000, 2), Decimal::ZERO, 0, 0, None);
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
        let v = validate_promo(&code, Decimal::new(1000, 2), Decimal::ZERO, 0, 0, None);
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
        );
        assert!(v.valid);
        assert!(v.free_shipping);
        assert_eq!(v.discount_amount, Decimal::ZERO);
    }

    #[test]
    fn rejects_inactive() {
        let mut code = make_code("percentage", pct(10), None, 1, Decimal::ZERO, None, None);
        code.is_active = false;
        let v = validate_promo(&code, Decimal::new(1000, 2), Decimal::ZERO, 0, 0, None);
        assert!(!v.valid);
    }

    #[test]
    fn rejects_expired() {
        let mut code = make_code("percentage", pct(10), None, 1, Decimal::ZERO, None, None);
        code.valid_until = Some(Utc::now() - Duration::hours(1));
        let v = validate_promo(&code, Decimal::new(1000, 2), Decimal::ZERO, 0, 0, None);
        assert!(!v.valid);
    }

    #[test]
    fn rejects_not_yet_valid() {
        let mut code = make_code("percentage", pct(10), None, 1, Decimal::ZERO, None, None);
        code.valid_from = Utc::now() + Duration::days(1);
        let v = validate_promo(&code, Decimal::new(1000, 2), Decimal::ZERO, 0, 0, None);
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
        let v = validate_promo(&code, Decimal::new(1000, 2), Decimal::ZERO, 100, 0, None);
        assert!(!v.valid);
    }

    #[test]
    fn rejects_per_customer_exceeded() {
        let code = make_code("percentage", pct(10), None, 1, Decimal::ZERO, None, None);
        let v = validate_promo(&code, Decimal::new(1000, 2), Decimal::ZERO, 0, 1, None);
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
        let v = validate_promo(&code, Decimal::new(1000, 2), Decimal::ZERO, 0, 0, None);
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
        );
        assert!(v.valid);
    }

    #[test]
    fn unknown_discount_type_invalid() {
        let code = make_code("bogus", pct(10), None, 1, Decimal::ZERO, None, None);
        let v = validate_promo(&code, Decimal::new(1000, 2), Decimal::ZERO, 0, 0, None);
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
}
