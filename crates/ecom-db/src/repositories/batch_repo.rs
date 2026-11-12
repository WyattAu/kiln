use chrono::{DateTime, Utc};
use ecom_core::filter::ListBatchesFilter;
use ecom_core::pagination::PaginationParams;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct BatchRow {
    pub id: Uuid,
    pub batch_number: String,
    pub product_variant_id: Uuid,
    pub quantity: i32,
    pub remaining_quantity: i32,
    pub cost_price: Decimal,
    pub manufacturing_date: Option<chrono::NaiveDate>,
    pub expiry_date: Option<chrono::NaiveDate>,
    pub status: String,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub lot_number: Option<String>,
    /// HPLC assay purity (e.g. 99.2 = 99.2%). Owner-loaded from the
    /// published certificate; NULL until entered.
    pub purity: Option<Decimal>,
    pub purity_coa_url: Option<String>,
    pub heavy_metals_coa_url: Option<String>,
    pub endotoxin_coa_url: Option<String>,
    pub manufacturer: Option<String>,
    pub manufacturing_facility: Option<String>,
    pub test_methods: Option<serde_json::Value>,
    pub certificates: Option<serde_json::Value>,
    /// Per-constituent purity/content measurements (JSONB array).
    pub constituents: Option<serde_json::Value>,
    pub status_history: Option<serde_json::Value>,
    pub deleted_at: Option<DateTime<Utc>>,
    /// Product display name — populated by the admin list JOIN; `None` elsewhere.
    #[sqlx(default)]
    pub product_name: Option<String>,
    /// Variant display name — populated by the admin list JOIN; `None` elsewhere.
    #[sqlx(default)]
    pub variant_name: Option<String>,
    /// Variant SKU — populated by the admin list JOIN; `None` elsewhere.
    #[sqlx(default)]
    pub variant_sku: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusChange {
    pub status: String,
    pub changed_at: String,
    pub changed_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ExpiringBatchAlert {
    /// Batch UUID.
    pub batch_id: Uuid,
    /// Batch number.
    pub batch_number: String,
    /// Expiry date (nullable).
    pub expiry_date: Option<chrono::NaiveDate>,
    /// Days until expiry, computed by the database.
    pub days_until_expiry: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpiringBatchWithAlert {
    pub batch: BatchRow,
    pub days_until_expiry: i32,
    pub alert_level: String,
}

/// COA URL triple, used for the customer-facing fallback.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CoaUrls {
    /// Purity analysis certificate URL.
    pub purity_coa_url: Option<String>,
    /// Heavy metals analysis certificate URL.
    pub heavy_metals_coa_url: Option<String>,
    /// Endotoxin analysis certificate URL.
    pub endotoxin_coa_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct BatchVariantStockRow {
    pub id: Uuid,
    pub batch_id: Uuid,
    pub product_variant_id: Uuid,
    pub quantity_assigned: i32,
    pub quantity_remaining: i32,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateBatch {
    pub batch_number: String,
    pub product_variant_id: Uuid,
    pub quantity: i32,
    pub cost_price: Decimal,
    pub manufacturing_date: Option<String>,
    pub expiry_date: Option<String>,
    pub notes: Option<String>,
    pub manufacturer: Option<String>,
    pub manufacturing_facility: Option<String>,
    pub purity: Option<Decimal>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateBatch {
    pub batch_number: Option<String>,
    pub product_variant_id: Option<Uuid>,
    pub quantity: Option<i32>,
    pub remaining_quantity: Option<i32>,
    pub cost_price: Option<Decimal>,
    pub manufacturing_date: Option<String>,
    pub expiry_date: Option<String>,
    pub status: Option<String>,
    pub notes: Option<String>,
    pub manufacturer: Option<String>,
    pub manufacturing_facility: Option<String>,
    pub purity: Option<Decimal>,
    pub purity_coa_url: Option<String>,
    pub heavy_metals_coa_url: Option<String>,
    pub endotoxin_coa_url: Option<String>,
    pub lot_number: Option<String>,
    pub test_methods: Option<serde_json::Value>,
    pub certificates: Option<serde_json::Value>,
    pub constituents: Option<serde_json::Value>,
}

#[derive(Clone)]
pub struct BatchRepo {
    pool: PgPool,
}

impl BatchRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    #[allow(clippy::too_many_lines)]
    /// Paginated list of batches. `include_deleted=false` (the default) hides
    /// soft-deleted batches and excludes them from the count.
    ///
    /// NOTE: The SELECT column list is duplicated across `LIST_ACTIVE` / `LIST_ALL`.
    /// Rust's `concat!()` only accepts string literals (not const identifiers),
    /// and a `const_format` dependency is not warranted for a 2-location DRY.
    /// When a `BatchRow` column is added, update all 4 const SQL strings in
    /// lockstep — the compiler won't catch a mismatch because sqlx chooses
    /// columns by name, not position.
    pub async fn list(
        &self,
        filter: &ListBatchesFilter,
        pag: &PaginationParams,
        include_deleted: bool,
    ) -> Result<(Vec<BatchRow>, i64), sqlx::Error> {
        // Two `const` SQL literals per branch (active vs all) so the `SQLX_OFFLINE`
        // cache in `.sqlx/` covers all 4 query variants at build time. Optional
        // filter clauses use the `($N::TYPE IS NULL OR ...)` pattern so a single
        // static SQL handles every filter combination without runtime string
        // interpolation. `format!()` here would defeat the offline cache.
        // $1=search, $2=status, $3=variant, $4=sort_by, $5=sort_order,
        // $6=expiring_soon, $7=missing_purity_coa, $8=low_stock,
        // $9=limit, $10=offset.
        const LIST_ACTIVE: &str = "SELECT b.id, b.batch_number, b.product_variant_id, b.quantity, b.remaining_quantity, \
                    b.cost_price, b.manufacturing_date, b.expiry_date, b.status::text, b.notes, \
                    b.created_at, b.updated_at, b.lot_number, b.purity, b.purity_coa_url, b.heavy_metals_coa_url, b.endotoxin_coa_url, \
                    b.manufacturer, b.manufacturing_facility, b.test_methods, b.certificates, b.constituents, b.status_history, b.deleted_at, \
                    p.name AS product_name, pv.name AS variant_name, pv.sku AS variant_sku \
             FROM batches b \
             JOIN product_variants pv ON pv.id = b.product_variant_id \
             JOIN products p ON p.id = pv.product_id \
             WHERE b.deleted_at IS NULL \
               AND ($1::text IS NULL OR b.batch_number ILIKE '%' || $1 || '%' OR pv.name ILIKE '%' || $1 || '%' OR pv.sku ILIKE '%' || $1 || '%' OR p.name ILIKE '%' || $1 || '%') \
               AND ($2::text IS NULL OR b.status::text = $2) \
               AND ($3::uuid IS NULL OR b.product_variant_id = $3) \
               AND ($6::bool IS NOT TRUE OR (b.expiry_date IS NOT NULL AND b.expiry_date <= CURRENT_DATE + INTERVAL '30 days')) \
               AND ($7::bool IS NOT TRUE OR b.purity_coa_url IS NULL) \
               AND ($8::bool IS NOT TRUE OR (b.quantity > 0 AND b.remaining_quantity * 10 < b.quantity)) \
             ORDER BY \
               CASE WHEN $4='batch_number'  AND $5='asc'  THEN b.batch_number  END ASC, \
               CASE WHEN $4='batch_number'  AND $5='desc' THEN b.batch_number  END DESC, \
               CASE WHEN $4='expiry_date'   AND $5='asc'  THEN b.expiry_date   END ASC, \
               CASE WHEN $4='expiry_date'   AND $5='desc' THEN b.expiry_date   END DESC, \
               CASE WHEN $4='created_at'    AND $5='asc'  THEN b.created_at    END ASC, \
               CASE WHEN $4='created_at'    AND $5='desc' THEN b.created_at    END DESC, \
               CASE WHEN $4='updated_at'    AND $5='asc'  THEN b.updated_at    END ASC, \
               CASE WHEN $4='updated_at'    AND $5='desc' THEN b.updated_at    END DESC, \
               CASE WHEN $4 NOT IN ('batch_number','expiry_date','created_at','updated_at') THEN b.created_at END DESC \
             LIMIT $9 OFFSET $10";
        const LIST_ALL: &str = "SELECT b.id, b.batch_number, b.product_variant_id, b.quantity, b.remaining_quantity, \
                    b.cost_price, b.manufacturing_date, b.expiry_date, b.status::text, b.notes, \
                    b.created_at, b.updated_at, b.lot_number, b.purity, b.purity_coa_url, b.heavy_metals_coa_url, b.endotoxin_coa_url, \
                    b.manufacturer, b.manufacturing_facility, b.test_methods, b.certificates, b.constituents, b.status_history, b.deleted_at, \
                    p.name AS product_name, pv.name AS variant_name, pv.sku AS variant_sku \
             FROM batches b \
             JOIN product_variants pv ON pv.id = b.product_variant_id \
             JOIN products p ON p.id = pv.product_id \
             WHERE ($1::text IS NULL OR b.batch_number ILIKE '%' || $1 || '%' OR pv.name ILIKE '%' || $1 || '%' OR pv.sku ILIKE '%' || $1 || '%' OR p.name ILIKE '%' || $1 || '%') \
               AND ($2::text IS NULL OR b.status::text = $2) \
               AND ($3::uuid IS NULL OR b.product_variant_id = $3) \
               AND ($6::bool IS NOT TRUE OR (b.expiry_date IS NOT NULL AND b.expiry_date <= CURRENT_DATE + INTERVAL '30 days')) \
               AND ($7::bool IS NOT TRUE OR b.purity_coa_url IS NULL) \
               AND ($8::bool IS NOT TRUE OR (b.quantity > 0 AND b.remaining_quantity * 10 < b.quantity)) \
             ORDER BY \
               CASE WHEN $4='batch_number'  AND $5='asc'  THEN b.batch_number  END ASC, \
               CASE WHEN $4='batch_number'  AND $5='desc' THEN b.batch_number  END DESC, \
               CASE WHEN $4='expiry_date'   AND $5='asc'  THEN b.expiry_date   END ASC, \
               CASE WHEN $4='expiry_date'   AND $5='desc' THEN b.expiry_date   END DESC, \
               CASE WHEN $4='created_at'    AND $5='asc'  THEN b.created_at    END ASC, \
               CASE WHEN $4='created_at'    AND $5='desc' THEN b.created_at    END DESC, \
               CASE WHEN $4='updated_at'    AND $5='asc'  THEN b.updated_at    END ASC, \
               CASE WHEN $4='updated_at'    AND $5='desc' THEN b.updated_at    END DESC, \
               CASE WHEN $4 NOT IN ('batch_number','expiry_date','created_at','updated_at') THEN b.created_at END DESC \
             LIMIT $9 OFFSET $10";
        const COUNT_ACTIVE: &str = "SELECT COUNT(*) FROM batches b \
                                JOIN product_variants pv ON pv.id = b.product_variant_id \
                                JOIN products p ON p.id = pv.product_id \
                                WHERE b.deleted_at IS NULL \
                                  AND ($1::text IS NULL OR b.batch_number ILIKE '%' || $1 || '%' OR pv.name ILIKE '%' || $1 || '%' OR pv.sku ILIKE '%' || $1 || '%' OR p.name ILIKE '%' || $1 || '%') \
                                  AND ($2::text IS NULL OR b.status::text = $2) \
                                  AND ($3::uuid IS NULL OR b.product_variant_id = $3) \
                                  AND ($4::bool IS NOT TRUE OR (b.expiry_date IS NOT NULL AND b.expiry_date <= CURRENT_DATE + INTERVAL '30 days')) \
                                  AND ($5::bool IS NOT TRUE OR b.purity_coa_url IS NULL) \
                                  AND ($6::bool IS NOT TRUE OR (b.quantity > 0 AND b.remaining_quantity * 10 < b.quantity))";
        const COUNT_ALL: &str = "SELECT COUNT(*) FROM batches b \
                              JOIN product_variants pv ON pv.id = b.product_variant_id \
                              JOIN products p ON p.id = pv.product_id \
                              WHERE ($1::text IS NULL OR b.batch_number ILIKE '%' || $1 || '%' OR pv.name ILIKE '%' || $1 || '%' OR pv.sku ILIKE '%' || $1 || '%' OR p.name ILIKE '%' || $1 || '%') \
                                AND ($2::text IS NULL OR b.status::text = $2) \
                                AND ($3::uuid IS NULL OR b.product_variant_id = $3) \
                                AND ($4::bool IS NOT TRUE OR (b.expiry_date IS NOT NULL AND b.expiry_date <= CURRENT_DATE + INTERVAL '30 days')) \
                                AND ($5::bool IS NOT TRUE OR b.purity_coa_url IS NULL) \
                                AND ($6::bool IS NOT TRUE OR (b.quantity > 0 AND b.remaining_quantity * 10 < b.quantity))";

        let limit = i64::from(pag.per_page());
        let offset = (i64::from(pag.page()) - 1) * limit;
        let search = filter.search.as_deref();
        let status: Option<String> = filter.status.as_ref().map(std::string::ToString::to_string);
        let variant = filter.product_variant_id.as_ref();
        let (rows_sql, count_sql) = if include_deleted {
            (LIST_ALL, COUNT_ALL)
        } else {
            (LIST_ACTIVE, COUNT_ACTIVE)
        };
        let rows = sqlx::query_as::<_, BatchRow>(rows_sql)
            .bind(search)
            .bind(status.as_deref())
            .bind(variant)
            .bind(filter.sort_by.as_str())
            .bind(filter.sort_order.as_str())
            .bind(filter.expiring_soon)
            .bind(filter.missing_purity_coa)
            .bind(filter.low_stock)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;
        let count: (i64,) = sqlx::query_as(count_sql)
            .bind(search)
            .bind(status.as_deref())
            .bind(variant)
            .bind(filter.expiring_soon)
            .bind(filter.missing_purity_coa)
            .bind(filter.low_stock)
            .fetch_one(&self.pool)
            .await?;
        Ok((rows, count.0))
    }

    /// Single-batch lookup. `include_deleted=false` (the default) returns
    /// `None` for soft-deleted batches — admin path passes `true` for the
    /// show-deleted toggle.
    pub async fn find_by_id(
        &self,
        id: Uuid,
        include_deleted: bool,
    ) -> Result<Option<BatchRow>, sqlx::Error> {
        let filter = if include_deleted {
            ""
        } else {
            "AND deleted_at IS NULL"
        };
        let sql = format!(
            "SELECT id, batch_number, product_variant_id, quantity, remaining_quantity, \
                      cost_price, manufacturing_date, expiry_date, status::text, notes, \
                      created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url, \
                      manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at \
               FROM batches WHERE id = $1 {filter}"
        );
        sqlx::query_as::<_, BatchRow>(&sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn list_expiring(&self, days: i32) -> Result<Vec<BatchRow>, sqlx::Error> {
        sqlx::query_as::<_, BatchRow>(
            r"SELECT id, batch_number, product_variant_id, quantity, remaining_quantity,
                      cost_price, manufacturing_date, expiry_date, status::text, notes,
                      created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url,
                      manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at
               FROM batches
               WHERE status = 'active'
                 AND deleted_at IS NULL
                 AND expiry_date IS NOT NULL
                 AND expiry_date <= CURRENT_DATE + ($1 || ' days')::interval
               ORDER BY expiry_date ASC",
        )
        .bind(days)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn create(&self, input: CreateBatch) -> Result<BatchRow, sqlx::Error> {
        let mfg = input
            .manufacturing_date
            .and_then(|s| s.parse::<chrono::NaiveDate>().ok());
        let exp = input
            .expiry_date
            .and_then(|s| s.parse::<chrono::NaiveDate>().ok());
        let row = sqlx::query_as::<_, BatchRow>(
            r"INSERT INTO batches (batch_number, product_variant_id, quantity, remaining_quantity,
                                     cost_price, manufacturing_date, expiry_date, notes,
                                     manufacturer, manufacturing_facility, purity)
               VALUES ($1, $2, $3, $3, $4, $5, $6, $7, $8, $9, $10)
               RETURNING id, batch_number, product_variant_id, quantity, remaining_quantity,
                         cost_price, manufacturing_date, expiry_date, status::text, notes,
                         created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url,
                         manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at",
        )
        .bind(&input.batch_number)
        .bind(input.product_variant_id)
        .bind(input.quantity)
        .bind(input.cost_price)
        .bind(mfg)
        .bind(exp)
        .bind(&input.notes)
        .bind(&input.manufacturer)
        .bind(&input.manufacturing_facility)
        .bind(input.purity)
        .fetch_one(&self.pool)
        .await?;

        // Recalculate derived stock for all variants (batch is source of truth).
        if let Err(e) = self.recalculate_variant_stock().await {
            tracing::error!(error = %e, "Failed to recalculate variant stock after batch operation");
        }
        Ok(row)
    }

    pub async fn update(&self, id: Uuid, input: UpdateBatch) -> Result<BatchRow, sqlx::Error> {
        let mfg = input
            .manufacturing_date
            .and_then(|s| s.parse::<chrono::NaiveDate>().ok());
        let exp = input
            .expiry_date
            .and_then(|s| s.parse::<chrono::NaiveDate>().ok());
        sqlx::query_as::<_, BatchRow>(
            r"UPDATE batches SET
               batch_number = COALESCE($2, batch_number),
               quantity = COALESCE($3, quantity),
               remaining_quantity = COALESCE($4, remaining_quantity),
               cost_price = COALESCE($5, cost_price),
               manufacturing_date = COALESCE($6, manufacturing_date),
               expiry_date = COALESCE($7, expiry_date),
               status = COALESCE($8::batch_status, status),
               notes = COALESCE($9, notes),
               manufacturer = COALESCE($10, manufacturer),
               manufacturing_facility = COALESCE($11, manufacturing_facility),
               purity_coa_url = CASE WHEN $12 = '' THEN NULL ELSE COALESCE($12, purity_coa_url) END,
               heavy_metals_coa_url = CASE WHEN $13 = '' THEN NULL ELSE COALESCE($13, heavy_metals_coa_url) END,
               endotoxin_coa_url = CASE WHEN $14 = '' THEN NULL ELSE COALESCE($14, endotoxin_coa_url) END,
               lot_number = CASE WHEN $15 = '' THEN NULL ELSE COALESCE($15, lot_number) END,
               test_methods = COALESCE($16::jsonb, test_methods),
               certificates = COALESCE($17::jsonb, certificates),
               constituents = COALESCE($18::jsonb, constituents),
               product_variant_id = COALESCE($19, product_variant_id),
               purity = COALESCE($20, purity),
               updated_at = now()
               WHERE id = $1 AND deleted_at IS NULL
               RETURNING id, batch_number, product_variant_id, quantity, remaining_quantity,
                         cost_price, manufacturing_date, expiry_date, status::text, notes,
                         created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url,
                         manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at",
        )
        .bind(id)
        .bind(&input.batch_number)
        .bind(input.quantity)
        .bind(input.remaining_quantity)
        .bind(input.cost_price)
        .bind(mfg)
        .bind(exp)
        .bind(&input.status)
        .bind(&input.notes)
        .bind(&input.manufacturer)
        .bind(&input.manufacturing_facility)
        .bind(&input.purity_coa_url)
        .bind(&input.heavy_metals_coa_url)
        .bind(&input.endotoxin_coa_url)
        .bind(&input.lot_number)
        .bind(input.test_methods.as_ref().map(ToString::to_string))
        .bind(input.certificates.as_ref().map(ToString::to_string))
        .bind(input.constituents.as_ref().map(ToString::to_string))
        .bind(input.product_variant_id)
        .bind(input.purity)
        .fetch_one(&self.pool)
        .await?;

        // Recalculate derived stock (quantity/remaining/status may have changed).
        // Re-query the row since we need to return it after the recalculation.
        let row = sqlx::query_as::<_, BatchRow>(
            r"SELECT id, batch_number, product_variant_id, quantity, remaining_quantity,
                      cost_price, manufacturing_date, expiry_date, status::text, notes,
                      created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url,
                      manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at
               FROM batches WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;

        if let Err(e) = self.recalculate_variant_stock().await {
            tracing::error!(error = %e, "Failed to recalculate variant stock after batch operation");
        }
        Ok(row)
    }

    /// Append a status-change entry to the batch's `status_history` JSONB
    /// array without altering any other column. Mirrors the
    /// `jsonb_build_object` pattern used by
    /// `update_batch_status_with_history` so both code paths produce
    /// identical history rows.
    pub async fn append_status_history(
        &self,
        batch_id: Uuid,
        status: &str,
        user_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE batches SET status_history = status_history || jsonb_build_array(jsonb_build_object('status', $1::text, 'changed_at', now()::text, 'changed_by', $2::text)), updated_at = now() WHERE id = $3 AND deleted_at IS NULL",
        )
        .bind(status)
        .bind(user_id)
        .bind(batch_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Soft-delete a batch by setting `deleted_at = COALESCE(deleted_at, now())`.
    ///
    /// Idempotent: re-calling on the same id preserves the FIRST delete timestamp
    /// (so audit history is unambiguous). Returns `false` only when the id does
    /// not exist at all — the HTTP layer maps that to 404.
    pub async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let r = sqlx::query(
            "UPDATE batches SET deleted_at = COALESCE(deleted_at, now()), updated_at = CASE WHEN deleted_at IS NULL THEN now() ELSE updated_at END WHERE id = $1",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        let deleted = r.rows_affected() > 0;
        if deleted && let Err(e) = self.recalculate_variant_stock().await {
            tracing::error!(error = %e, "Failed to recalculate variant stock after batch operation");
        }
        Ok(deleted)
    }

    /// Per-batch stock allocations for a variant.
    ///
    /// The legacy `batch_variant_stocks` table was dropped in migration
    /// 1700000080 (it was never written to); stock is now derived from the
    /// `batches` table directly, mirroring `recalculate_variant_stock`'s
    /// active/non-deleted filter so allocations sum to `product_variants.stock`.
    pub async fn get_variant_stock(
        &self,
        variant_id: Uuid,
    ) -> Result<Vec<BatchVariantStockRow>, sqlx::Error> {
        sqlx::query_as::<_, BatchVariantStockRow>(
            r"SELECT b.id AS id,
                     b.id AS batch_id,
                     b.product_variant_id AS product_variant_id,
                     b.quantity AS quantity_assigned,
                     b.remaining_quantity AS quantity_remaining,
                     b.created_at AS created_at
               FROM batches b
               WHERE b.product_variant_id = $1
                 AND b.status = 'active'
                 AND b.deleted_at IS NULL
               ORDER BY b.created_at",
        )
        .bind(variant_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Single-batch lookup including certificate columns. Same semantics as
    /// `find_by_id` re: `include_deleted`.
    pub async fn get_batch_with_certificates(
        &self,
        batch_id: Uuid,
        include_deleted: bool,
    ) -> Result<Option<BatchRow>, sqlx::Error> {
        let filter = if include_deleted {
            ""
        } else {
            "AND deleted_at IS NULL"
        };
        let sql = format!(
            "SELECT id, batch_number, product_variant_id, quantity, remaining_quantity, \
                      cost_price, manufacturing_date, expiry_date, status::text, notes, \
                      created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url, \
                      manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at \
               FROM batches WHERE id = $1 {filter}"
        );
        sqlx::query_as::<_, BatchRow>(&sql)
            .bind(batch_id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn update_batch_status_with_history(
        &self,
        batch_id: Uuid,
        new_status: &str,
        user_id: &str,
    ) -> Result<BatchRow, sqlx::Error> {
        let row = sqlx::query_as::<_, BatchRow>(
            r"UPDATE batches SET
               status = $2::batch_status,
               status_history = status_history || jsonb_build_array(
                   jsonb_build_object(
                       'status', $2,
                       'changed_at', now()::text,
                       'changed_by', $3
                   )
               ),
               updated_at = now()
               WHERE id = $1 AND deleted_at IS NULL
               RETURNING id, batch_number, product_variant_id, quantity, remaining_quantity,
                         cost_price, manufacturing_date, expiry_date, status::text, notes,
                         created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url,
                         manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at",
        )
        .bind(batch_id)
        .bind(new_status)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?;

        // Status changes (e.g. active → expired/quarantined) affect derived stock.
        if let Err(e) = self.recalculate_variant_stock().await {
            tracing::error!(error = %e, "Failed to recalculate variant stock after batch operation");
        }
        Ok(row)
    }

    /// Get the most recent COA URLs for a product variant, across ALL batches.
    ///
    /// This is used for the customer-facing COA fallback: if the current active
    /// batch lacks its own COA, the most recent batch (any status) that HAD a
    /// COA provides the URLs. The customer always sees a COA for every batch.
    ///
    /// Returns `None` if no batch for this variant has ever had a COA.
    pub async fn get_latest_coa_for_variant(
        &self,
        variant_id: Uuid,
    ) -> Result<Option<CoaUrls>, sqlx::Error> {
        sqlx::query_as::<_, CoaUrls>(
            r"SELECT purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url
               FROM batches
               WHERE product_variant_id = $1
                 AND deleted_at IS NULL
                 AND (purity_coa_url IS NOT NULL
                      OR heavy_metals_coa_url IS NOT NULL
                      OR endotoxin_coa_url IS NOT NULL)
               ORDER BY created_at DESC
               LIMIT 1",
        )
        .bind(variant_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Recalculate `product_variants.stock` from active batches.
    ///
    /// Sums `batches.remaining_quantity` for each variant where the batch is
    /// `active` and not soft-deleted, then writes the result to
    /// `product_variants.stock`. Returns the number of rows updated.
    ///
    /// This is the authoritative stock recalculation — it reads from the
    /// `batches` table (the source of truth), NOT from the dead
    /// `batch_variant_stocks` table.
    pub async fn recalculate_variant_stock(&self) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE product_variants pv SET stock = (
                SELECT COALESCE(SUM(b.remaining_quantity), 0)
                FROM batches b
                WHERE b.product_variant_id = pv.id
                  AND b.status = 'active'
                  AND b.deleted_at IS NULL
            ), updated_at = now()",
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// List batches for a given product variant, newest first.
    pub async fn list_by_product_variant(
        &self,
        product_variant_id: Uuid,
    ) -> Result<Vec<BatchRow>, sqlx::Error> {
        sqlx::query_as::<_, BatchRow>(
            r"SELECT id, batch_number, product_variant_id, quantity, remaining_quantity,
                      cost_price, manufacturing_date, expiry_date, status::text, notes,
                      created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url,
                      manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at
               FROM batches WHERE product_variant_id = $1 AND deleted_at IS NULL ORDER BY created_at DESC",
        )
        .bind(product_variant_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Active batches expiring within 30 days (critical bucket).
    pub async fn list_critical_expiry(&self) -> Result<Vec<BatchRow>, sqlx::Error> {
        sqlx::query_as::<_, BatchRow>(
            r"SELECT id, batch_number, product_variant_id, quantity, remaining_quantity,
                      cost_price, manufacturing_date, expiry_date, status::text, notes,
                      created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url,
                      manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at
               FROM batches
               WHERE status = 'active'
                 AND deleted_at IS NULL
                 AND expiry_date IS NOT NULL
                 AND expiry_date <= CURRENT_DATE + INTERVAL '30 days'
               ORDER BY expiry_date ASC",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Active batches expiring between 31 and 60 days (warning bucket).
    pub async fn list_warning_expiry(&self) -> Result<Vec<BatchRow>, sqlx::Error> {
        sqlx::query_as::<_, BatchRow>(
            r"SELECT id, batch_number, product_variant_id, quantity, remaining_quantity,
                      cost_price, manufacturing_date, expiry_date, status::text, notes,
                      created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url,
                      manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at
               FROM batches
               WHERE status = 'active'
                 AND deleted_at IS NULL
                 AND expiry_date IS NOT NULL
                 AND expiry_date > CURRENT_DATE + INTERVAL '30 days'
                 AND expiry_date <= CURRENT_DATE + INTERVAL '60 days'
               ORDER BY expiry_date ASC",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Active batches expiring between 61 and 90 days (info bucket).
    pub async fn list_info_expiry(&self) -> Result<Vec<BatchRow>, sqlx::Error> {
        sqlx::query_as::<_, BatchRow>(
            r"SELECT id, batch_number, product_variant_id, quantity, remaining_quantity,
                      cost_price, manufacturing_date, expiry_date, status::text, notes,
                      created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url,
                      manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at
               FROM batches
               WHERE status = 'active'
                 AND deleted_at IS NULL
                 AND expiry_date IS NOT NULL
                 AND expiry_date > CURRENT_DATE + INTERVAL '60 days'
                 AND expiry_date <= CURRENT_DATE + INTERVAL '90 days'
               ORDER BY expiry_date ASC",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Record a COA document URL on a batch (sets `coa_upload_date` to now).
    pub async fn update_coa_document(&self, batch_id: Uuid, url: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE batches SET coa_document_url = $2, coa_upload_date = now(), updated_at = now() WHERE id = $1 AND deleted_at IS NULL",
        )
        .bind(batch_id)
        .bind(url)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Fetch the COA document URL for a batch.
    ///
    /// Outer `Option` distinguishes "batch not found" (`None`) from "batch found
    /// but no COA uploaded" (`Some(None)`).
    pub async fn get_coa_document(
        &self,
        batch_id: Uuid,
    ) -> Result<Option<Option<String>>, sqlx::Error> {
        sqlx::query_scalar("SELECT coa_document_url FROM batches WHERE id = $1")
            .bind(batch_id)
            .fetch_optional(&self.pool)
            .await
    }

    /// List expiring batches with days-until-expiry computed by the database.
    ///
    /// Simpler than `get_expiring_batches_with_alerts` — used by the
    /// public stock-alerts endpoint which only needs the batch ID, number,
    /// expiry date, and computed days.
    pub async fn list_expiring_alerts(
        &self,
        days: i32,
    ) -> Result<Vec<ExpiringBatchAlert>, sqlx::Error> {
        sqlx::query_as::<_, ExpiringBatchAlert>(
            r"SELECT b.id as batch_id, b.batch_number, b.expiry_date,
                     (b.expiry_date - CURRENT_DATE) as days_until_expiry
               FROM batches b
               WHERE b.status = 'active'
                 AND b.deleted_at IS NULL
                 AND b.expiry_date IS NOT NULL
                 AND b.expiry_date <= CURRENT_DATE + ($1 || ' days')::interval
               ORDER BY b.expiry_date ASC",
        )
        .bind(days)
        .fetch_all(&self.pool)
        .await
    }

    /// Update a single COA URL field on a batch by column name.
    ///
    /// `column` must be one of: `purity_coa_url`, `heavy_metals_coa_url`,
    /// `endotoxin_coa_url`.
    pub async fn update_coa_field(
        &self,
        id: Uuid,
        column: &str,
        url: &str,
    ) -> Result<BatchRow, sqlx::Error> {
        let sql = format!(
            r"UPDATE batches SET {column} = $1, updated_at = now() WHERE id = $2 AND deleted_at IS NULL
               RETURNING id, batch_number, product_variant_id, quantity, remaining_quantity,
                         cost_price, manufacturing_date, expiry_date, status::text, notes,
                         created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url,
                         manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at"
        );
        sqlx::query_as::<_, BatchRow>(&sql)
            .bind(url)
            .bind(id)
            .fetch_one(&self.pool)
            .await
    }

    pub async fn get_expiring_batches_with_alerts(
        &self,
        days_until_expiry: i32,
    ) -> Result<Vec<ExpiringBatchWithAlert>, sqlx::Error> {
        let rows = sqlx::query_as::<_, BatchRow>(
            r"SELECT id, batch_number, product_variant_id, quantity, remaining_quantity,
                      cost_price, manufacturing_date, expiry_date, status::text, notes,
                      created_at, updated_at, lot_number, purity, purity_coa_url, heavy_metals_coa_url, endotoxin_coa_url,
                      manufacturer, manufacturing_facility, test_methods, certificates, constituents, status_history, deleted_at
               FROM batches
               WHERE status = 'active'
                 AND deleted_at IS NULL
                 AND expiry_date IS NOT NULL
                 AND expiry_date <= CURRENT_DATE + ($1 || ' days')::interval
               ORDER BY expiry_date ASC",
        )
        .bind(days_until_expiry)
        .fetch_all(&self.pool)
        .await?;

        let result = rows
            .into_iter()
            .map(|batch| {
                let days = batch.expiry_date.map_or(i32::MAX, |exp| {
                    let now = chrono::Utc::now().date_naive();
                    #[allow(clippy::cast_possible_truncation)]
                    let d = (exp - now).num_days() as i32;
                    d
                });

                let alert_level = if days <= 0 {
                    "expired"
                } else if days <= 14 {
                    "critical"
                } else if days <= 30 {
                    "warning"
                } else {
                    "info"
                }
                .to_string();

                ExpiringBatchWithAlert {
                    batch,
                    days_until_expiry: days,
                    alert_level,
                }
            })
            .collect();

        Ok(result)
    }

    /// Public batch lookup by batch number.
    ///
    /// JOINs `batches → product_variants → products` in a single query and
    /// returns the customer-facing fields (batch number, product/variant names,
    /// manufacturing/expiry dates, COA URLs, and status). Used by the
    /// `/api/v1/batches/lookup/{batch_number}` public endpoint so customers can
    /// verify their products by typing a batch number.
    pub async fn find_by_batch_number(
        &self,
        batch_number: &str,
    ) -> Result<Option<BatchLookupRow>, sqlx::Error> {
        sqlx::query_as::<_, BatchLookupRow>(
            r"SELECT b.batch_number,
                      p.name AS product_name,
                      pv.name AS variant_name,
                      b.manufacturing_date,
                      b.expiry_date,
                      b.purity,
                      b.purity_coa_url,
                      b.heavy_metals_coa_url,
                      b.endotoxin_coa_url,
                      b.status::text AS status
               FROM batches b
               JOIN product_variants pv ON pv.id = b.product_variant_id
               JOIN products p ON p.id = pv.product_id
               WHERE b.batch_number = $1 AND b.deleted_at IS NULL",
        )
        .bind(batch_number)
        .fetch_optional(&self.pool)
        .await
    }

    /// Count active (non-deleted) batches grouped by status.
    ///
    /// Returns a vector of `(status, count)` pairs ordered by count descending,
    /// used by the admin dashboard footer summary.
    pub async fn count_by_status(&self) -> Result<Vec<BatchStatusCount>, sqlx::Error> {
        sqlx::query_as::<_, BatchStatusCount>(
            "SELECT status::text AS status, COUNT(*)::bigint AS count FROM batches WHERE deleted_at IS NULL GROUP BY status ORDER BY count DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Ops tile counts for the admin batches page, computed server-side so
    /// the numbers are exact regardless of list pagination.
    pub async fn summary(&self) -> Result<BatchSummary, sqlx::Error> {
        sqlx::query_as::<_, BatchSummary>(
            r"SELECT
                 COUNT(*) FILTER (WHERE status::text IN ('recalled', 'quarantined')) AS recalled_quarantined,
                 COUNT(*) FILTER (WHERE expiry_date IS NOT NULL AND expiry_date <= CURRENT_DATE + INTERVAL '30 days') AS expiring_soon,
                 COUNT(*) FILTER (WHERE purity_coa_url IS NULL) AS no_purity_coa,
                 COUNT(*) FILTER (WHERE quantity > 0 AND remaining_quantity * 10 < quantity) AS low_stock
               FROM batches
               WHERE deleted_at IS NULL",
        )
        .fetch_one(&self.pool)
        .await
    }
}

/// Status-count pair for the admin dashboard summary.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct BatchStatusCount {
    /// Batch status.
    pub status: String,
    /// Number of non-deleted batches with that status.
    pub count: i64,
}

/// Ops tile counts for the admin batches page.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct BatchSummary {
    /// Non-deleted batches in `recalled` or `quarantined` status.
    pub recalled_quarantined: i64,
    /// Non-deleted batches expiring within 30 days (includes already-expired).
    pub expiring_soon: i64,
    /// Non-deleted batches without an own purity COA URL.
    pub no_purity_coa: i64,
    /// Non-deleted batches below 10% remaining stock.
    pub low_stock: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct BatchLookupRow {
    /// Batch number.
    pub batch_number: String,
    /// Product display name.
    pub product_name: String,
    /// Variant display name.
    pub variant_name: String,
    /// Manufacturing date.
    pub manufacturing_date: Option<chrono::NaiveDate>,
    /// Expiry date.
    pub expiry_date: Option<chrono::NaiveDate>,
    /// HPLC assay purity value, when published (e.g. 99.2 = 99.2%).
    pub purity: Option<Decimal>,
    /// Purity analysis certificate URL.
    pub purity_coa_url: Option<String>,
    /// Heavy metals analysis certificate URL.
    pub heavy_metals_coa_url: Option<String>,
    /// Endotoxin analysis certificate URL.
    pub endotoxin_coa_url: Option<String>,
    /// Batch status.
    pub status: String,
}

/// One active stock reservation: an order item assigned to a batch and
/// not yet released (released items have `batch_id` cleared).
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct BatchReservationRow {
    pub order_id: Uuid,
    pub order_number: String,
    pub order_status: String,
    pub product_name: String,
    pub variant_name: String,
    pub quantity: i32,
    pub reserved_at: DateTime<Utc>,
}

/// List the active reservations against one batch — the "which orders
/// hold reservations on this item?" view (`RESEARCH_LOOP` cycle 7,
/// iteration 1; the Medusa-informed observability landing).
///
/// Ordered by reservation age: the oldest rows are the ones the timeout
/// worker should have released, so age is the leak signal.
pub async fn list_batch_reservations(
    pool: &sqlx::PgPool,
    batch_id: Uuid,
    limit: i64,
) -> Result<Vec<BatchReservationRow>, sqlx::Error> {
    sqlx::query_as::<_, BatchReservationRow>(
        r"SELECT oi.order_id, o.order_number, o.status::text AS order_status,
                  oi.product_name, oi.variant_name, oi.quantity,
                  oi.created_at AS reserved_at
             FROM order_items oi
             JOIN orders o ON o.id = oi.order_id
            WHERE oi.batch_id = $1
            ORDER BY oi.created_at DESC
            LIMIT $2",
    )
    .bind(batch_id)
    .bind(limit)
    .fetch_all(pool)
    .await
}
