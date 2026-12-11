//! Web Push storage + send pipeline (order status + courier run offers).
//!
//! Subscriptions are per-owner (`user_id` for customers, `rider_profile_id`
//! for approved riders); browser endpoints dedupe via the UNIQUE constraint.
//! Dead endpoints (410 Gone / 404 from the push service) are pruned on send.
//!
//! The VAPID private key and subject live in env (`VAPID_PRIVATE_KEY`,
//! `VAPID_SUBJECT`); absent key = sender disabled with a startup warning
//! (subscriptions still collect, nothing sends).

use chrono::{DateTime, Utc};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// A stored push subscription row.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PushSubscription {
    pub id: Uuid,
    pub user_id: Option<Uuid>,
    pub rider_profile_id: Option<Uuid>,
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    pub user_agent: Option<String>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

/// Repository for Web Push subscriptions.
#[derive(Clone)]
pub struct PushSubscriptionRepo {
    pool: PgPool,
}

impl PushSubscriptionRepo {
    /// Create a repo handle.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Upsert a subscription (same endpoint = same browser).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn subscribe(
        &self,
        user_id: Option<Uuid>,
        rider_profile_id: Option<Uuid>,
        endpoint: &str,
        p256dh: &str,
        auth: &str,
        user_agent: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO push_subscriptions
                    (id, user_id, rider_profile_id, endpoint, p256dh, auth, user_agent)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (endpoint) DO UPDATE
                SET user_id = $2, rider_profile_id = $3,
                    p256dh = $5, auth = $6, user_agent = $7,
                    last_used_at = now()",
        )
        .bind(Uuid::now_v7())
        .bind(user_id)
        .bind(rider_profile_id)
        .bind(endpoint)
        .bind(p256dh)
        .bind(auth)
        .bind(user_agent)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Remove a subscription by endpoint (unsubscribe / pruned).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn unsubscribe(&self, endpoint: &str) -> Result<bool, sqlx::Error> {
        let result = sqlx::query("DELETE FROM push_subscriptions WHERE endpoint = $1")
            .bind(endpoint)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Subscriptions for a customer account.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn for_user(&self, user_id: Uuid) -> Result<Vec<PushSubscription>, sqlx::Error> {
        sqlx::query_as::<_, PushSubscription>(
            "SELECT id, user_id, rider_profile_id, endpoint, p256dh, auth,
                    user_agent, created_at, last_used_at
               FROM push_subscriptions WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Subscriptions for a rider profile.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn for_rider(
        &self,
        rider_profile_id: Uuid,
    ) -> Result<Vec<PushSubscription>, sqlx::Error> {
        sqlx::query_as::<_, PushSubscription>(
            "SELECT id, user_id, rider_profile_id, endpoint, p256dh, auth,
                    user_agent, created_at, last_used_at
               FROM push_subscriptions WHERE rider_profile_id = $1",
        )
        .bind(rider_profile_id)
        .fetch_all(&self.pool)
        .await
    }

    /// All rider subscriptions (run-offer broadcasts) touched in the last
    /// 30 days — stale browsers excluded.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn active_rider_subs(&self) -> Result<Vec<PushSubscription>, sqlx::Error> {
        sqlx::query_as::<_, PushSubscription>(
            "SELECT id, user_id, rider_profile_id, endpoint, p256dh, auth,
                    user_agent, created_at, last_used_at
               FROM push_subscriptions
              WHERE rider_profile_id IS NOT NULL
                AND (last_used_at IS NULL OR last_used_at > now() - INTERVAL '30 days')",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Stamp last-used after a successful send.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn touch(&self, endpoint: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE push_subscriptions SET last_used_at = now() WHERE endpoint = $1")
            .bind(endpoint)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
