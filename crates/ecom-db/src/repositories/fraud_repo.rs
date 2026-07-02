//! Repository for the `fraud_scores` table.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `fraud_scores` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct FraudScoreRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub risk_score: i32,
    pub risk_level: String,
    pub triggered_rules: serde_json::Value,
    pub reviewed_by: Option<Uuid>,
    pub reviewed_at: Option<DateTime<Utc>>,
    pub review_decision: Option<String>,
    pub review_notes: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Input for creating a fraud score.
#[derive(Debug)]
pub struct CreateFraudScore {
    pub order_id: Uuid,
    pub risk_score: i32,
    pub risk_level: String,
    pub triggered_rules: serde_json::Value,
}

/// Repository for fraud-score database operations.
#[derive(Clone)]
pub struct FraudRepo {
    pool: PgPool,
}

impl FraudRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create(&self, input: CreateFraudScore) -> Result<FraudScoreRow, sqlx::Error> {
        sqlx::query_as::<_, FraudScoreRow>(
            r"INSERT INTO fraud_scores (order_id, risk_score, risk_level, triggered_rules)
             VALUES ($1, $2, $3, $4)
             RETURNING *",
        )
        .bind(input.order_id)
        .bind(input.risk_score)
        .bind(input.risk_level)
        .bind(input.triggered_rules)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn find_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<FraudScoreRow>, sqlx::Error> {
        sqlx::query_as::<_, FraudScoreRow>("SELECT * FROM fraud_scores WHERE order_id = $1")
            .bind(order_id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn list_pending_reviews(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<FraudScoreRow>, i64), sqlx::Error> {
        let offset = (page - 1).max(0) * limit;
        let rows = sqlx::query_as::<_, FraudScoreRow>(
            r"SELECT * FROM fraud_scores
              WHERE review_decision IS NULL AND risk_level IN ('medium', 'high')
              ORDER BY created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) = sqlx::query_as(
            r"SELECT COUNT(*) FROM fraud_scores
              WHERE review_decision IS NULL AND risk_level IN ('medium', 'high')",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok((rows, count.0))
    }

    pub async fn resolve(
        &self,
        order_id: Uuid,
        reviewed_by: Uuid,
        decision: &str,
        notes: Option<&str>,
    ) -> Result<FraudScoreRow, sqlx::Error> {
        sqlx::query_as::<_, FraudScoreRow>(
            r"UPDATE fraud_scores SET
                reviewed_by = $2,
                reviewed_at = NOW(),
                review_decision = $3,
                review_notes = $4
              WHERE order_id = $1
              RETURNING *",
        )
        .bind(order_id)
        .bind(reviewed_by)
        .bind(decision)
        .bind(notes)
        .fetch_one(&self.pool)
        .await
    }
}
