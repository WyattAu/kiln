use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CheckoutSessionRow {
    pub id: Uuid,
    pub email: String,
    pub cart: serde_json::Value,
    pub locale: String,
    pub display_currency: String,
    pub session_id: Uuid,
    pub visitor_id: Option<String>,
    pub ip_address: Option<String>,
    pub country: Option<String>,
    pub city: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub referrer: Option<String>,
    pub utm_source: Option<String>,
    pub utm_medium: Option<String>,
    pub utm_campaign: Option<String>,
    pub utm_term: Option<String>,
    pub utm_content: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub converted_at: Option<DateTime<Utc>>,
    pub converted_order_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct CheckoutSessionFilters {
    pub search: Option<String>,
    pub country: Option<String>,
    pub utm_source: Option<String>,
    pub status: Option<String>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
    #[serde(default)]
    pub exclude_test: Option<bool>,
}

#[derive(Clone)]
pub struct CheckoutSessionRepo {
    pool: PgPool,
}

impl CheckoutSessionRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    #[allow(clippy::too_many_arguments, clippy::missing_panics_doc)]
    pub async fn upsert(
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
    ) -> Result<CheckoutSessionRow, sqlx::Error> {
        let email = email.trim().to_lowercase();
        // NOTE: `ip_address` is `inet` in Postgres but `Option<String>` on
        // this struct — sqlx has no `inet -> String` decoder (see
        // `audit_repo`, which selects `ip_address::text` for the same
        // reason). Every `RETURNING *` / `SELECT *` here must cast, or
        // row decoding fails and every caller sees a 500.
        sqlx::query_as::<_, CheckoutSessionRow>(
            r"WITH existing AS (
                 SELECT id FROM checkout_sessions
                  WHERE session_id = $2 AND converted_at IS NULL
                  ORDER BY updated_at DESC LIMIT 1
               ),
               updated AS (
                 UPDATE checkout_sessions cs
                    SET email = $1, cart = $3, locale = $4, display_currency = $5,
                        visitor_id = COALESCE($6, visitor_id),
                        ip_address = COALESCE($7::inet, ip_address),
                        country = COALESCE($8, country),
                        city = COALESCE($9, city),
                        latitude = COALESCE($10, latitude),
                        longitude = COALESCE($11, longitude),
                        referrer = COALESCE($12, referrer),
                        utm_source = COALESCE($13, utm_source),
                        utm_medium = COALESCE($14, utm_medium),
                        utm_campaign = COALESCE($15, utm_campaign),
                        utm_term = COALESCE($16, utm_term),
                        utm_content = COALESCE($17, utm_content),
                        updated_at = now()
                  WHERE cs.id = (SELECT id FROM existing)
                 RETURNING id, email, cart, locale, display_currency, session_id,
                           visitor_id, ip_address::text AS ip_address, country, city,
                           latitude, longitude, referrer, utm_source, utm_medium,
                           utm_campaign, utm_term, utm_content, created_at, updated_at,
                           converted_at, converted_order_id
               ),
               inserted AS (
                 INSERT INTO checkout_sessions
                   (email, cart, locale, display_currency, session_id, visitor_id,
                    ip_address, country, city, latitude, longitude,
                    referrer, utm_source, utm_medium, utm_campaign, utm_term, utm_content)
                 SELECT $1, $3, $4, $5, $2, $6,
                        $7::inet, $8, $9, $10, $11,
                        $12, $13, $14, $15, $16, $17
                  WHERE NOT EXISTS (SELECT 1 FROM existing)
                 RETURNING id, email, cart, locale, display_currency, session_id,
                           visitor_id, ip_address::text AS ip_address, country, city,
                           latitude, longitude, referrer, utm_source, utm_medium,
                           utm_campaign, utm_term, utm_content, created_at, updated_at,
                           converted_at, converted_order_id
               )
               SELECT id, email, cart, locale, display_currency, session_id,
                      visitor_id, ip_address, country, city,
                      latitude, longitude, referrer, utm_source, utm_medium,
                      utm_campaign, utm_term, utm_content, created_at, updated_at,
                      converted_at, converted_order_id
                 FROM updated
               UNION ALL
               SELECT id, email, cart, locale, display_currency, session_id,
                      visitor_id, ip_address, country, city,
                      latitude, longitude, referrer, utm_source, utm_medium,
                      utm_campaign, utm_term, utm_content, created_at, updated_at,
                      converted_at, converted_order_id
                 FROM inserted",
        )
        .bind(email)
        .bind(session_id)
        .bind(cart)
        .bind(locale)
        .bind(display_currency)
        .bind(visitor_id)
        .bind(ip_address)
        .bind(country)
        .bind(city)
        .bind(latitude)
        .bind(longitude)
        .bind(referrer)
        .bind(utm_source)
        .bind(utm_medium)
        .bind(utm_campaign)
        .bind(utm_term)
        .bind(utm_content)
        .fetch_one(&self.pool)
        .await
    }

    #[allow(clippy::missing_panics_doc, clippy::too_many_lines, unused_assignments)]
    pub async fn list_abandoned(
        &self,
        filters: &CheckoutSessionFilters,
    ) -> Result<(Vec<CheckoutSessionRow>, i64), sqlx::Error> {
        let page = i64::from(filters.page.unwrap_or(1).max(1));
        let limit = i64::from(filters.per_page.unwrap_or(20).clamp(1, 100));
        let offset = (page - 1) * limit;
        let search = filters
            .search
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let exclude_test = filters.exclude_test.unwrap_or(false);
        let country = filters
            .country
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let utm_source = filters
            .utm_source
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let status = filters.status.as_deref().unwrap_or("abandoned");
        let mut where_clauses = Vec::new();
        match status {
            "converted" => where_clauses.push("converted_at IS NOT NULL".to_string()),
            "all" => where_clauses.push(
                "(converted_at IS NULL AND updated_at < now() - interval '1 hour' OR converted_at IS NOT NULL)"
                    .to_string(),
            ),
            _ => {
                where_clauses.push("converted_at IS NULL".to_string());
                where_clauses.push("updated_at < now() - interval '1 hour'".to_string());
            }
        }
        if exclude_test {
            where_clauses.push(ecom_core::tenancy::sql_test_email_conditions("email"));
        }

        let mut param_idx = 1u32;
        let mut search_idx: Option<u32> = None;
        let mut country_idx: Option<u32> = None;
        let mut utm_idx: Option<u32> = None;

        if search.is_some() {
            search_idx = Some(param_idx);
            param_idx += 1;
            where_clauses.push(format!("email ILIKE ${}", search_idx.unwrap()));
        }
        if country.is_some() {
            country_idx = Some(param_idx);
            param_idx += 1;
            where_clauses.push(format!("country = ${}", country_idx.unwrap()));
        }
        if utm_source.is_some() {
            utm_idx = Some(param_idx);
            param_idx += 1;
            where_clauses.push(format!("utm_source = ${}", utm_idx.unwrap()));
        }

        let where_sql = where_clauses.join(" AND ");
        let limit_idx = param_idx;
        let offset_idx = param_idx + 1;

        let list_sql = format!(
            "SELECT id, email, cart, locale, display_currency, session_id, visitor_id, ip_address::text AS ip_address, country, city, latitude, longitude, referrer, utm_source, utm_medium, utm_campaign, utm_term, utm_content, created_at, updated_at, converted_at, converted_order_id FROM checkout_sessions WHERE {where_sql} ORDER BY updated_at DESC LIMIT ${limit_idx} OFFSET ${offset_idx}"
        );
        let count_sql = format!("SELECT COUNT(*) FROM checkout_sessions WHERE {where_sql}");

        let mut list_q = sqlx::query_as::<_, CheckoutSessionRow>(&list_sql);
        let mut count_q = sqlx::query_as::<_, (i64,)>(&count_sql);

        if let Some(s) = search.as_ref() {
            let like = format!("%{s}%");
            list_q = list_q.bind(like.clone());
            count_q = count_q.bind(like);
        }
        if let Some(c) = country.as_ref() {
            list_q = list_q.bind(c);
            count_q = count_q.bind(c);
        }
        if let Some(u) = utm_source.as_ref() {
            list_q = list_q.bind(u);
            count_q = count_q.bind(u);
        }

        list_q = list_q.bind(limit).bind(offset);

        let rows = list_q.fetch_all(&self.pool).await?;
        let (total,) = count_q.fetch_one(&self.pool).await?;
        Ok((rows, total))
    }

    pub async fn mark_converted(
        &self,
        email: &str,
        session_id: Uuid,
        order_id: Uuid,
    ) -> Result<u64, sqlx::Error> {
        let email = email.trim().to_lowercase();
        let res = sqlx::query(
            r"UPDATE checkout_sessions
                SET converted_at = now(), converted_order_id = $3, updated_at = now()
              WHERE email = $1 AND session_id = $2 AND converted_at IS NULL",
        )
        .bind(email)
        .bind(session_id)
        .bind(order_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// The live checkout session that converted into `order_id`, if any.
    ///
    /// The allowance-gated admission site binds a presented allowance to
    /// the order through this row: no converted session means no
    /// checkout the allowance could have been issued for, and the
    /// admission refuses (fail closed).
    pub async fn find_by_converted_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<CheckoutSessionRow>, sqlx::Error> {
        sqlx::query_as::<_, CheckoutSessionRow>(
            "SELECT id, email, cart, locale, display_currency, session_id, \
                    visitor_id, ip_address::text AS ip_address, country, city, \
                    latitude, longitude, referrer, utm_source, utm_medium, \
                    utm_campaign, utm_term, utm_content, created_at, updated_at, \
                    converted_at, converted_order_id \
             FROM checkout_sessions WHERE converted_order_id = $1 \
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn purge_expired(&self, older_than: DateTime<Utc>) -> Result<u64, sqlx::Error> {
        let res = sqlx::query("DELETE FROM checkout_sessions WHERE created_at < $1")
            .bind(older_than)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }
}
