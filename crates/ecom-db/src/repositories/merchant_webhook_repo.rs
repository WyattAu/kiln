//! Outbound merchant webhook endpoints and deliveries (G-PLATFORM-01).

use chrono::{DateTime, Utc};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, sqlx::FromRow, serde::Serialize)]
pub struct WebhookEndpointRow {
    pub id: Uuid,
    pub url: String,
    pub secret: String,
    pub events: Vec<String>,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow, serde::Serialize)]
pub struct WebhookDeliveryRow {
    pub id: Uuid,
    pub endpoint_id: Uuid,
    pub event_type: String,
    pub payload: serde_json::Value,
    pub status: String,
    pub attempts: i32,
    pub next_retry_at: DateTime<Utc>,
    pub last_status_code: Option<i32>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
}

pub struct MerchantWebhookRepo {
    pool: PgPool,
}

impl MerchantWebhookRepo {
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Enabled endpoints subscribed to `event_type` (`'*'` wildcard).
    pub async fn enabled_for_event(
        &self,
        event_type: &str,
    ) -> Result<Vec<WebhookEndpointRow>, sqlx::Error> {
        sqlx::query_as::<_, WebhookEndpointRow>(
            r"SELECT id, url, secret, events, enabled, created_at
                 FROM merchant_webhook_endpoints
                WHERE enabled = true
                  AND ('*' = ANY(events) OR $1 = ANY(events))",
        )
        .bind(event_type)
        .fetch_all(&self.pool)
        .await
    }

    /// Queue a delivery attempt for an endpoint.
    pub async fn enqueue(
        &self,
        endpoint_id: Uuid,
        event_type: &str,
        payload: &serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"INSERT INTO merchant_webhook_deliveries
                  (endpoint_id, event_type, payload) VALUES ($1, $2, $3)",
        )
        .bind(endpoint_id)
        .bind(event_type)
        .bind(payload)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Deliveries due for an attempt (CAS-claimed by setting attempts).
    pub async fn claim_due(
        &self,
        limit: i64,
    ) -> Result<Vec<WebhookDeliveryRow>, sqlx::Error> {
        let claimed: Vec<(Uuid,)> = sqlx::query_as(
            r#"UPDATE merchant_webhook_deliveries d
                    SET attempts = d.attempts + 1
                   FROM (
                       SELECT id FROM merchant_webhook_deliveries
                        WHERE status = 'pending' AND next_retry_at <= now()
                        ORDER BY next_retry_at
                        LIMIT $1
                        FOR UPDATE SKIP LOCKED
                   ) due
                  WHERE d.id = due.id
               RETURNING d.id"#,
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        let ids: Vec<Uuid> = claimed.into_iter().map(|(id,)| id).collect();
        sqlx::query_as::<_, WebhookDeliveryRow>(
            r"SELECT id, endpoint_id, event_type, payload, status, attempts,
                      next_retry_at, last_status_code, last_error, created_at
                 FROM merchant_webhook_deliveries
                WHERE id = ANY($1)",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
    }

    /// Record a success.
    pub async fn mark_delivered(
        &self,
        id: Uuid,
        status_code: i32,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"UPDATE merchant_webhook_deliveries
                  SET status = 'delivered', last_status_code = $2, last_error = NULL
                WHERE id = $1",
        )
        .bind(id)
        .bind(status_code)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Record a failure with exponential backoff; terminal after 5.
    pub async fn record_failure(
        &self,
        id: Uuid,
        status_code: Option<i32>,
        error: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE merchant_webhook_deliveries
                    SET status = CASE WHEN attempts >= 5 THEN 'failed'
                                      ELSE 'pending' END,
                        next_retry_at = now()
                                      + (CASE attempts
                                             WHEN 1 THEN interval '1 minute'
                                             WHEN 2 THEN interval '5 minutes'
                                             WHEN 3 THEN interval '30 minutes'
                                             WHEN 4 THEN interval '2 hours'
                                             ELSE interval '6 hours' END),
                        last_status_code = $2,
                        last_error = $3
                  WHERE id = $1"#,
        )
        .bind(id)
        .bind(status_code)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Endpoints CRUD.
    pub async fn list_endpoints(&self) -> Result<Vec<WebhookEndpointRow>, sqlx::Error> {
        sqlx::query_as::<_, WebhookEndpointRow>(
            r"SELECT id, url, secret, events, enabled, created_at
                 FROM merchant_webhook_endpoints ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    pub async fn create_endpoint(
        &self,
        url: &str,
        secret: &str,
        events: &[String],
    ) -> Result<WebhookEndpointRow, sqlx::Error> {
        sqlx::query_as::<_, WebhookEndpointRow>(
            r#"INSERT INTO merchant_webhook_endpoints (url, secret, events)
                    VALUES ($1, $2, $3)
               RETURNING id, url, secret, events, enabled, created_at"#,
        )
        .bind(url)
        .bind(secret)
        .bind(events)
        .fetch_one(&self.pool)
        .await
    }

    /// Rotate the signing secret.
    pub async fn rotate_secret(
        &self,
        id: Uuid,
        new_secret: &str,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE merchant_webhook_endpoints SET secret = $2 WHERE id = $1",
        )
        .bind(id)
        .bind(new_secret)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn set_enabled(&self, id: Uuid, enabled: bool) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE merchant_webhook_endpoints SET enabled = $2 WHERE id = $1",
        )
        .bind(id)
        .bind(enabled)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn delete_endpoint(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let result =
            sqlx::query("DELETE FROM merchant_webhook_endpoints WHERE id = $1")
                .bind(id)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Recent deliveries for an endpoint, newest first.
    pub async fn recent_deliveries(
        &self,
        endpoint_id: Uuid,
        limit: i64,
    ) -> Result<Vec<WebhookDeliveryRow>, sqlx::Error> {
        sqlx::query_as::<_, WebhookDeliveryRow>(
            r"SELECT id, endpoint_id, event_type, payload, status, attempts,
                      next_retry_at, last_status_code, last_error, created_at
                 FROM merchant_webhook_deliveries
                WHERE endpoint_id = $1
                ORDER BY created_at DESC LIMIT $2",
        )
        .bind(endpoint_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }
}
