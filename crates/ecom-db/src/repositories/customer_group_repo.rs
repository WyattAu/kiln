//! Repository for customer groups and user-group assignments.

use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CustomerGroupRow {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub discount_percent: rust_decimal::Decimal,
    pub tax_exempt: bool,
    pub payment_terms: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateGroup {
    pub name: Option<String>,
    pub description: Option<String>,
    pub discount_percent: Option<rust_decimal::Decimal>,
    pub tax_exempt: Option<bool>,
    pub payment_terms: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateGroup {
    pub name: String,
    pub description: Option<String>,
    pub discount_percent: Option<rust_decimal::Decimal>,
    pub tax_exempt: Option<bool>,
    pub payment_terms: Option<String>,
}

#[derive(Clone)]
pub struct CustomerGroupRepo {
    pool: PgPool,
}

impl CustomerGroupRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn list_all(&self) -> Result<Vec<CustomerGroupRow>, sqlx::Error> {
        sqlx::query_as::<_, CustomerGroupRow>("SELECT * FROM customer_groups ORDER BY name")
            .fetch_all(&self.pool)
            .await
    }

    pub async fn create(&self, input: CreateGroup) -> Result<CustomerGroupRow, sqlx::Error> {
        sqlx::query_as::<_, CustomerGroupRow>(
            r"INSERT INTO customer_groups (name, description, discount_percent, tax_exempt, payment_terms)
             VALUES ($1, $2, COALESCE($3, 0), COALESCE($4, false), $5)
             RETURNING *",
        )
        .bind(input.name)
        .bind(input.description)
        .bind(input.discount_percent)
        .bind(input.tax_exempt)
        .bind(input.payment_terms)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn update(
        &self,
        id: Uuid,
        input: UpdateGroup,
    ) -> Result<CustomerGroupRow, sqlx::Error> {
        sqlx::query_as::<_, CustomerGroupRow>(
            r"UPDATE customer_groups SET
                name = COALESCE($2, name),
                description = COALESCE($3, description),
                discount_percent = COALESCE($4, discount_percent),
                tax_exempt = COALESCE($5, tax_exempt),
                payment_terms = COALESCE($6, payment_terms)
              WHERE id = $1
              RETURNING *",
        )
        .bind(id)
        .bind(&input.name)
        .bind(&input.description)
        .bind(input.discount_percent)
        .bind(input.tax_exempt)
        .bind(&input.payment_terms)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query("DELETE FROM customer_groups WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Get the primary group for a user (highest discount).
    pub async fn get_user_group(
        &self,
        user_id: Uuid,
    ) -> Result<Option<CustomerGroupRow>, sqlx::Error> {
        sqlx::query_as::<_, CustomerGroupRow>(
            r"SELECT g.* FROM customer_groups g
              JOIN user_group_assignments a ON a.group_id = g.id
              WHERE a.user_id = $1
              ORDER BY g.discount_percent DESC
              LIMIT 1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn assign_user(
        &self,
        user_id: Uuid,
        group_id: Uuid,
        assigned_by: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"INSERT INTO user_group_assignments (user_id, group_id, assigned_by)
             VALUES ($1, $2, $3)
             ON CONFLICT (user_id, group_id) DO NOTHING",
        )
        .bind(user_id)
        .bind(group_id)
        .bind(assigned_by)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn unassign_user(&self, user_id: Uuid, group_id: Uuid) -> Result<bool, sqlx::Error> {
        let result =
            sqlx::query("DELETE FROM user_group_assignments WHERE user_id = $1 AND group_id = $2")
                .bind(user_id)
                .bind(group_id)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn list_user_assignments(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<CustomerGroupRow>, sqlx::Error> {
        sqlx::query_as::<_, CustomerGroupRow>(
            r"SELECT g.* FROM customer_groups g
              JOIN user_group_assignments a ON a.group_id = g.id
              WHERE a.user_id = $1
              ORDER BY g.discount_percent DESC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
    }
}
