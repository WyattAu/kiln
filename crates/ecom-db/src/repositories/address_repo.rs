use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `addresses` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AddressRow {
    pub id: Uuid,
    pub label: String,
    pub line1: String,
    pub line2: Option<String>,
    pub city: String,
    pub county: Option<String>,
    pub postcode: String,
    pub country: String,
    pub is_default: bool,
}

/// Repository for the `addresses` table.
#[derive(Clone)]
pub struct AddressRepo {
    pool: PgPool,
}

impl AddressRepo {
    /// Create a new address repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// List all addresses for a user, defaults first, then oldest first.
    pub async fn list_by_user(&self, user_id: Uuid) -> Result<Vec<AddressRow>, sqlx::Error> {
        sqlx::query_as::<_, AddressRow>(
            r"SELECT id, label, line1, line2, city, county, postcode, country, is_default
               FROM addresses WHERE user_id = $1 ORDER BY is_default DESC, created_at ASC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Clear the default flag on all of a user's addresses.
    pub async fn clear_defaults(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE addresses SET is_default = false WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Insert a new address and return its id.
    #[allow(clippy::too_many_arguments, clippy::similar_names)]
    pub async fn create(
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
        sqlx::query_scalar(
            r"INSERT INTO addresses (user_id, label, line1, line2, city, county, postcode, country, is_default)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
        )
        .bind(user_id)
        .bind(label)
        .bind(line1)
        .bind(line2)
        .bind(city)
        .bind(county)
        .bind(postcode)
        .bind(country)
        .bind(is_default)
        .fetch_one(&self.pool)
        .await
    }

    /// Delete an address scoped to a user. Returns `true` if a row was removed.
    pub async fn delete(&self, id: Uuid, user_id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query("DELETE FROM addresses WHERE id = $1 AND user_id = $2")
            .bind(id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Update an address scoped to a user. Returns `true` if a row was updated.
    #[allow(clippy::too_many_arguments, clippy::similar_names)]
    pub async fn update(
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
        let result = sqlx::query(
            r"UPDATE addresses SET label = $3, line1 = $4, line2 = $5, city = $6, county = $7,
               postcode = $8, country = $9, is_default = $10
               WHERE id = $1 AND user_id = $2",
        )
        .bind(id)
        .bind(user_id)
        .bind(label)
        .bind(line1)
        .bind(line2)
        .bind(city)
        .bind(county)
        .bind(postcode)
        .bind(country)
        .bind(is_default)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}
