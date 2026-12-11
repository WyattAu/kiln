//! Repository for the `notification_preferences` table.
//!
//! Each user has exactly one preferences row (auto-created by a
//! database trigger when the user registers). This repository
//! provides read + partial-update operations.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `notification_preferences` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
#[allow(clippy::struct_excessive_bools)]
pub struct NotificationPrefsRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub order_confirmations: bool,
    pub shipping_notifications: bool,
    pub marketing_promotional: bool,
    pub reorder_reminders: bool,
    pub review_requests: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Partial-update payload — only provided fields are changed.
#[derive(Debug, Deserialize, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct UpdateNotificationPrefs {
    pub order_confirmations: Option<bool>,
    pub shipping_notifications: Option<bool>,
    pub marketing_promotional: Option<bool>,
    pub reorder_reminders: Option<bool>,
    pub review_requests: Option<bool>,
}

/// Repository for notification-preference database operations.
#[derive(Clone)]
pub struct NotificationPrefsRepo {
    pool: PgPool,
}

impl NotificationPrefsRepo {
    /// Create a new notification-preferences repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Fetch the preferences for a user.
    /// Creates defaults if the row doesn't exist (e.g. users created before
    /// the trigger was added).
    pub async fn get_or_create(&self, user_id: Uuid) -> Result<NotificationPrefsRow, sqlx::Error> {
        sqlx::query_as::<_, NotificationPrefsRow>(
            r"INSERT INTO notification_preferences (user_id)
               VALUES ($1)
               ON CONFLICT (user_id) DO NOTHING;
               SELECT * FROM notification_preferences WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Update preferences for a user (partial update, COALESCE pattern).
    pub async fn update(
        &self,
        user_id: Uuid,
        input: UpdateNotificationPrefs,
    ) -> Result<NotificationPrefsRow, sqlx::Error> {
        sqlx::query_as::<_, NotificationPrefsRow>(
            r"UPDATE notification_preferences SET
                  order_confirmations   = COALESCE($2, order_confirmations),
                  shipping_notifications = COALESCE($3, shipping_notifications),
                  marketing_promotional  = COALESCE($4, marketing_promotional),
                  reorder_reminders     = COALESCE($5, reorder_reminders),
                  review_requests       = COALESCE($6, review_requests),
                  updated_at            = NOW()
               WHERE user_id = $1
               RETURNING *",
        )
        .bind(user_id)
        .bind(input.order_confirmations)
        .bind(input.shipping_notifications)
        .bind(input.marketing_promotional)
        .bind(input.reorder_reminders)
        .bind(input.review_requests)
        .fetch_one(&self.pool)
        .await
    }

    /// Check whether a user has a specific notification type enabled.
    pub async fn is_enabled(
        &self,
        user_id: Uuid,
        channel: NotificationChannel,
    ) -> Result<bool, sqlx::Error> {
        let column = channel.as_db_column();
        let query = format!(
            r"SELECT COALESCE(
                  (SELECT {column} FROM notification_preferences WHERE user_id = $1),
                  true
               )"
        );
        let (enabled,): (bool,) = sqlx::query_as(&query)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(enabled)
    }
}

/// The set of notification channels a user can opt in/out of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationChannel {
    OrderConfirmations,
    ShippingNotifications,
    MarketingPromotional,
    ReorderReminders,
    ReviewRequests,
}

impl NotificationChannel {
    /// Map to the database column name.
    #[must_use]
    pub const fn as_db_column(self) -> &'static str {
        match self {
            Self::OrderConfirmations => "order_confirmations",
            Self::ShippingNotifications => "shipping_notifications",
            Self::MarketingPromotional => "marketing_promotional",
            Self::ReorderReminders => "reorder_reminders",
            Self::ReviewRequests => "review_requests",
        }
    }

    /// Map from the string name (used by the HTTP query layer).
    ///
    /// Returns `None` for unknown names so callers can produce a 400 error.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "order_confirmations" => Some(Self::OrderConfirmations),
            "shipping_notifications" => Some(Self::ShippingNotifications),
            "marketing_promotional" => Some(Self::MarketingPromotional),
            "reorder_reminders" => Some(Self::ReorderReminders),
            "review_requests" => Some(Self::ReviewRequests),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_column_mapping() {
        assert_eq!(
            NotificationChannel::OrderConfirmations.as_db_column(),
            "order_confirmations"
        );
        assert_eq!(
            NotificationChannel::MarketingPromotional.as_db_column(),
            "marketing_promotional"
        );
    }

    #[test]
    fn channel_from_name_roundtrip() {
        for variant in [
            NotificationChannel::OrderConfirmations,
            NotificationChannel::ShippingNotifications,
            NotificationChannel::MarketingPromotional,
            NotificationChannel::ReorderReminders,
            NotificationChannel::ReviewRequests,
        ] {
            let name = variant.as_db_column();
            assert_eq!(NotificationChannel::from_name(name), Some(variant));
        }
    }

    #[test]
    fn channel_from_name_unknown() {
        assert_eq!(NotificationChannel::from_name("bogus"), None);
    }
}
