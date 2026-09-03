//! Rider profile repository.
//!
//! Maps auth users to dispatch riders. Each profile links a
//! `users` row to a `dispatch_zones` zone and tracks rider
//! operational details.

use chrono::{DateTime, Utc};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// A rider profile row.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct RiderProfile {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub phone: Option<String>,
    pub vehicle_type: Option<String>,
    pub is_active: bool,
    /// Onboarding lifecycle: `pending` (self-signup, awaiting admin
    /// approval) → `approved` | `suspended`. Only `approved` riders can
    /// claim delivery work.
    pub status: String,
    pub zone_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Lifecycle statuses for [`RiderProfile::status`].
pub mod rider_status {
    /// Self-registered, awaiting admin approval.
    pub const PENDING: &str = "pending";
    /// Approved for delivery work.
    pub const APPROVED: &str = "approved";
    /// Blocked from delivery work.
    pub const SUSPENDED: &str = "suspended";
}

/// Rider profile repository.
#[derive(Debug, Clone)]
pub struct RiderProfileRepo {
    pool: PgPool,
}

impl RiderProfileRepo {
    /// Create a repo handle.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create or update a rider profile.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn upsert(
        &self,
        user_id: Uuid,
        name: &str,
        phone: Option<&str>,
        vehicle_type: Option<&str>,
        zone_id: Option<Uuid>,
    ) -> Result<RiderProfile, sqlx::Error> {
        sqlx::query_as::<_, RiderProfile>(
            "INSERT INTO rider_profiles (id, user_id, name, phone, vehicle_type, zone_id, status)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (user_id) DO UPDATE
                SET name = $3, phone = $4, vehicle_type = $5, zone_id = $6, updated_at = now()
             RETURNING id, user_id, name, phone, vehicle_type, is_active, status, zone_id, created_at, updated_at",
        )
        .bind(Uuid::now_v7())
        .bind(user_id)
        .bind(name)
        .bind(phone)
        .bind(vehicle_type)
        .bind(zone_id)
        .bind(rider_status::PENDING)
        .fetch_one(&self.pool)
        .await
    }

    /// Look up a rider profile by auth user ID.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn get_by_user_id(&self, user_id: Uuid) -> Result<Option<RiderProfile>, sqlx::Error> {
        sqlx::query_as::<_, RiderProfile>(
            "SELECT id, user_id, name, phone, vehicle_type, is_active, status, zone_id, created_at, updated_at
             FROM rider_profiles WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Get rider profile by profile ID.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn get(&self, id: Uuid) -> Result<Option<RiderProfile>, sqlx::Error> {
        sqlx::query_as::<_, RiderProfile>(
            "SELECT id, user_id, name, phone, vehicle_type, is_active, status, zone_id, created_at, updated_at
             FROM rider_profiles WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// List all rider profiles.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn list(&self) -> Result<Vec<RiderProfile>, sqlx::Error> {
        sqlx::query_as::<_, RiderProfile>(
            "SELECT id, user_id, name, phone, vehicle_type, is_active, status, zone_id, created_at, updated_at
             FROM rider_profiles ORDER BY name",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Set the onboarding lifecycle status (`pending`/`approved`/`suspended`).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn set_status(&self, id: Uuid, status: &str) -> Result<u64, sqlx::Error> {
        let result =
            sqlx::query("UPDATE rider_profiles SET status = $2, updated_at = now() WHERE id = $1")
                .bind(id)
                .bind(status)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected())
    }

    /// Toggle rider active status.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn set_active(&self, id: Uuid, active: bool) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE rider_profiles SET is_active = $2, updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(active)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}
