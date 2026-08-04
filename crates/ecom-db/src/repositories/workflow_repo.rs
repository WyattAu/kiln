use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Workflow rule configuration.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct WorkflowRuleRow {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub trigger_event: String,
    pub conditions: serde_json::Value,
    pub actions: serde_json::Value,
    pub is_enabled: bool,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Workflow execution log entry.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct WorkflowExecutionRow {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub rule_name: String,
    pub trigger_event: String,
    pub entity_type: Option<String>,
    pub entity_id: Option<Uuid>,
    pub actions_executed: i32,
    pub actions_failed: i32,
    pub status: String,
    pub error_message: Option<String>,
    pub executed_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateWorkflowRule {
    pub name: String,
    pub description: Option<String>,
    pub trigger_event: String,
    pub conditions: serde_json::Value,
    pub actions: serde_json::Value,
}

#[derive(Debug, Deserialize)]
pub struct UpdateWorkflowRule {
    pub name: Option<String>,
    pub description: Option<String>,
    pub conditions: Option<serde_json::Value>,
    pub actions: Option<serde_json::Value>,
    pub is_enabled: Option<bool>,
}

#[derive(Clone)]
pub struct WorkflowRepo {
    pool: PgPool,
}

impl WorkflowRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn list_rules(&self) -> Result<Vec<WorkflowRuleRow>, sqlx::Error> {
        sqlx::query_as::<_, WorkflowRuleRow>(
            "SELECT id, name, description, trigger_event, conditions, actions, is_enabled, created_by, created_at, updated_at FROM workflow_rules ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    pub async fn get_rule(&self, id: Uuid) -> Result<Option<WorkflowRuleRow>, sqlx::Error> {
        sqlx::query_as::<_, WorkflowRuleRow>(
            "SELECT id, name, description, trigger_event, conditions, actions, is_enabled, created_by, created_at, updated_at FROM workflow_rules WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn create_rule(
        &self,
        input: &CreateWorkflowRule,
        created_by: Option<Uuid>,
    ) -> Result<WorkflowRuleRow, sqlx::Error> {
        sqlx::query_as::<_, WorkflowRuleRow>(
            "INSERT INTO workflow_rules (name, description, trigger_event, conditions, actions, created_by) VALUES ($1, $2, $3, $4, $5, $6) RETURNING id, name, description, trigger_event, conditions, actions, is_enabled, created_by, created_at, updated_at",
        )
        .bind(&input.name)
        .bind(&input.description)
        .bind(&input.trigger_event)
        .bind(&input.conditions)
        .bind(&input.actions)
        .bind(created_by)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn update_rule(
        &self,
        id: Uuid,
        input: &UpdateWorkflowRule,
    ) -> Result<WorkflowRuleRow, sqlx::Error> {
        sqlx::query_as::<_, WorkflowRuleRow>(
            "UPDATE workflow_rules SET name = COALESCE($2, name), description = COALESCE($3, description), conditions = COALESCE($4, conditions), actions = COALESCE($5, actions), is_enabled = COALESCE($6, is_enabled), updated_at = now() WHERE id = $1 RETURNING id, name, description, trigger_event, conditions, actions, is_enabled, created_by, created_at, updated_at",
        )
        .bind(id)
        .bind(&input.name)
        .bind(&input.description)
        .bind(&input.conditions)
        .bind(&input.actions)
        .bind(input.is_enabled)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn delete_rule(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM workflow_rules WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "signature mirrors workflow_executions columns 1:1"
    )]
    pub async fn log_execution(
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
    ) -> Result<WorkflowExecutionRow, sqlx::Error> {
        sqlx::query_as::<_, WorkflowExecutionRow>(
            "INSERT INTO workflow_executions (rule_id, rule_name, trigger_event, entity_type, entity_id, actions_executed, actions_failed, status, error_message) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id, rule_id, rule_name, trigger_event, entity_type, entity_id, actions_executed, actions_failed, status, error_message, executed_at",
        )
        .bind(rule_id)
        .bind(rule_name)
        .bind(trigger_event)
        .bind(entity_type)
        .bind(entity_id)
        .bind(executed)
        .bind(failed)
        .bind(status)
        .bind(error)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn list_executions(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<WorkflowExecutionRow>, i64), sqlx::Error> {
        let items = sqlx::query_as::<_, WorkflowExecutionRow>(
            "SELECT id, rule_id, rule_name, trigger_event, entity_type, entity_id, actions_executed, actions_failed, status, error_message, executed_at FROM workflow_executions ORDER BY executed_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM workflow_executions")
            .fetch_one(&self.pool)
            .await?;
        Ok((items, total.0))
    }

    /// Get enabled rules for a specific trigger event.
    pub async fn get_enabled_for_trigger(
        &self,
        trigger_event: &str,
    ) -> Result<Vec<WorkflowRuleRow>, sqlx::Error> {
        sqlx::query_as::<_, WorkflowRuleRow>(
            "SELECT id, name, description, trigger_event, conditions, actions, is_enabled, created_by, created_at, updated_at FROM workflow_rules WHERE trigger_event = $1 AND is_enabled = true",
        )
        .bind(trigger_event)
        .fetch_all(&self.pool)
        .await
    }
}
