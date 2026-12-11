use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Alert rule configuration.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AlertRuleRow {
    pub id: Uuid,
    pub name: String,
    pub metric: String,
    pub threshold: rust_decimal::Decimal,
    pub operator: String,
    pub channel: String,
    pub webhook_url: Option<String>,
    pub is_enabled: bool,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Alert history entry.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AlertHistoryRow {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub rule_name: String,
    pub metric: String,
    pub threshold: rust_decimal::Decimal,
    pub actual_value: rust_decimal::Decimal,
    pub channel: String,
    pub status: String,
    pub sent_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateAlertRule {
    pub name: String,
    pub metric: String,
    pub threshold: rust_decimal::Decimal,
    pub operator: Option<String>,
    pub channel: Option<String>,
    pub webhook_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateAlertRule {
    pub name: Option<String>,
    pub threshold: Option<rust_decimal::Decimal>,
    pub operator: Option<String>,
    pub channel: Option<String>,
    pub webhook_url: Option<String>,
    pub is_enabled: Option<bool>,
}

#[derive(Clone)]
pub struct AlertRepo {
    pool: PgPool,
}

impl AlertRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn list_rules(&self) -> Result<Vec<AlertRuleRow>, sqlx::Error> {
        sqlx::query_as::<_, AlertRuleRow>(
            "SELECT id, name, metric, threshold, operator, channel, webhook_url, is_enabled, created_by, created_at, updated_at FROM alert_rules ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    pub async fn get_rule(&self, id: Uuid) -> Result<Option<AlertRuleRow>, sqlx::Error> {
        sqlx::query_as::<_, AlertRuleRow>(
            "SELECT id, name, metric, threshold, operator, channel, webhook_url, is_enabled, created_by, created_at, updated_at FROM alert_rules WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn create_rule(
        &self,
        input: &CreateAlertRule,
        created_by: Option<Uuid>,
    ) -> Result<AlertRuleRow, sqlx::Error> {
        sqlx::query_as::<_, AlertRuleRow>(
            "INSERT INTO alert_rules (name, metric, threshold, operator, channel, webhook_url, created_by) VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id, name, metric, threshold, operator, channel, webhook_url, is_enabled, created_by, created_at, updated_at",
        )
        .bind(&input.name)
        .bind(&input.metric)
        .bind(input.threshold)
        .bind(input.operator.as_deref().unwrap_or("gte"))
        .bind(input.channel.as_deref().unwrap_or("email"))
        .bind(&input.webhook_url)
        .bind(created_by)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn update_rule(
        &self,
        id: Uuid,
        input: &UpdateAlertRule,
    ) -> Result<AlertRuleRow, sqlx::Error> {
        sqlx::query_as::<_, AlertRuleRow>(
            "UPDATE alert_rules SET name = COALESCE($2, name), threshold = COALESCE($3, threshold), operator = COALESCE($4, operator), channel = COALESCE($5, channel), webhook_url = COALESCE($6, webhook_url), is_enabled = COALESCE($7, is_enabled), updated_at = now() WHERE id = $1 RETURNING id, name, metric, threshold, operator, channel, webhook_url, is_enabled, created_by, created_at, updated_at",
        )
        .bind(id)
        .bind(&input.name)
        .bind(input.threshold)
        .bind(&input.operator)
        .bind(&input.channel)
        .bind(&input.webhook_url)
        .bind(input.is_enabled)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn delete_rule(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM alert_rules WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "signature mirrors alert_history columns 1:1"
    )]
    pub async fn log_trigger(
        &self,
        rule_id: Uuid,
        rule_name: &str,
        metric: &str,
        threshold: rust_decimal::Decimal,
        actual: rust_decimal::Decimal,
        channel: &str,
        status: &str,
    ) -> Result<AlertHistoryRow, sqlx::Error> {
        sqlx::query_as::<_, AlertHistoryRow>(
            "INSERT INTO alert_history (rule_id, rule_name, metric, threshold, actual_value, channel, status) VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id, rule_id, rule_name, metric, threshold, actual_value, channel, status, sent_at",
        )
        .bind(rule_id)
        .bind(rule_name)
        .bind(metric)
        .bind(threshold)
        .bind(actual)
        .bind(channel)
        .bind(status)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn list_history(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<AlertHistoryRow>, i64), sqlx::Error> {
        let items = sqlx::query_as::<_, AlertHistoryRow>(
            "SELECT id, rule_id, rule_name, metric, threshold, actual_value, channel, status, sent_at FROM alert_history ORDER BY sent_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM alert_history")
            .fetch_one(&self.pool)
            .await?;
        Ok((items, total.0))
    }

    /// Get enabled rules for a specific metric.
    pub async fn get_enabled_rules_for_metric(
        &self,
        metric: &str,
    ) -> Result<Vec<AlertRuleRow>, sqlx::Error> {
        sqlx::query_as::<_, AlertRuleRow>(
            "SELECT id, name, metric, threshold, operator, channel, webhook_url, is_enabled, created_by, created_at, updated_at FROM alert_rules WHERE metric = $1 AND is_enabled = true",
        )
        .bind(metric)
        .fetch_all(&self.pool)
        .await
    }
}
