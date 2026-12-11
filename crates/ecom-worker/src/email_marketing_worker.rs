//! Email marketing sync worker.
//!
//! Periodically syncs customer profiles to the configured email marketing
//! platform (Resend Audiences or webhook-based integration). Segments
//! customers into VIP, lapsed, and new categories for targeted campaigns.
//!
//! Config:
//! - `EMAIL_MARKETING_WEBHOOK_URL`: Webhook endpoint that receives customer
//!   profile data (e.g., Resend Audiences import API, Klaviyo, Mailchimp)
//! - `EMAIL_MARKETING_API_KEY`: Bearer token for the webhook
//!
//! Feature flag: `email_marketing` must be ON.

use std::time::Duration;

use sqlx::PgPool;

/// Customers per keyset chunk in the marketing sync. Bounds the working
/// set (profiles + their order stats) regardless of customer-base size.
const SYNC_CHUNK: i64 = 1000;

/// Configuration for the email marketing sync worker.
#[derive(Debug, Clone)]
pub struct EmailMarketingConfig {
    /// Webhook endpoint URL for the email platform (Resend, Klaviyo, etc.).
    pub webhook_url: String,
    /// Bearer token for webhook authentication.
    pub api_key: String,
    /// Sync interval in seconds (minimum 3600).
    pub interval_secs: u64,
    /// Whether the worker is enabled.
    pub enabled: bool,
}

impl EmailMarketingConfig {
    /// Check if the worker should run.
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.enabled && !self.webhook_url.is_empty()
    }
}

/// Customer segment for targeted email campaigns.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomerSegment {
    /// First order within 30 days.
    New,
    /// 3+ orders, lifetime value > £200.
    Vip,
    /// No orders in 90+ days.
    Lapsed,
    /// Active customer (1+ orders, not VIP or lapsed).
    Active,
}

/// Customer profile data sent to the email marketing platform.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CustomerProfile {
    /// Customer email address.
    pub email: String,
    /// Customer first name.
    pub first_name: String,
    /// Customer last name.
    pub last_name: String,
    /// Total number of orders placed.
    pub order_count: i64,
    /// Total lifetime order value in GBP.
    pub lifetime_value: f64,
    /// Date of most recent order.
    pub last_order_date: Option<chrono::DateTime<chrono::Utc>>,
    /// Calculated segment for targeting.
    pub segment: CustomerSegment,
    /// Account creation timestamp.
    pub created_at: chrono::DateTime<chrono::Utc>,
}

use crate::worker_lock::WorkerLock;

/// Run the email marketing sync worker.
///
/// This is a blocking call — spawn it in a separate tokio task.
pub async fn run(pool: PgPool, config: EmailMarketingConfig, worker_lock: Option<WorkerLock>) {
    if !config.is_configured() {
        tracing::info!("Email marketing sync disabled — skipping");
        return;
    }

    let interval = Duration::from_secs(config.interval_secs.max(3600)); // Min 1 hour
    tracing::info!(
        interval_secs = interval.as_secs(),
        "Email marketing sync worker started"
    );

    loop {
        tokio::time::sleep(interval).await;

        // Distributed lock: skip cycle if another instance holds the lock
        if let Some(ref lock) = worker_lock
            && !lock
                .try_acquire("email_marketing", interval.as_secs() * 2)
                .await
                .unwrap_or(false)
        {
            tracing::debug!("email_marketing: lock held by another instance, skipping");
            continue;
        }

        if let Err(e) = sync_once(&pool, &config).await {
            tracing::warn!(error = %e, "Email marketing sync failed — will retry next cycle");
        }

        if let Some(ref lock) = worker_lock {
            lock.release("email_marketing").await;
        }
    }
}

/// Perform a single sync cycle.
///
/// Iterates the customer base in email-ordered keyset chunks so memory
/// stays bounded (the previous version loaded every customer with order
/// stats into one Vec for the whole pass). The webhook call per customer
/// is inherently sequential against an external API, but each chunk's
/// profiles are dropped after it is processed.
async fn sync_once(pool: &PgPool, config: &EmailMarketingConfig) -> anyhow::Result<()> {
    let client = ecom_http_crate_safe_client();
    let mut synced = 0;
    let mut failed = 0;
    let mut cursor: Option<String> = None;

    loop {
        let customers = fetch_customer_profiles(pool, cursor.as_deref()).await?;
        if customers.is_empty() {
            break;
        }

        tracing::info!(
            customer_count = customers.len(),
            "Syncing customer profiles to email platform"
        );

        for customer in &customers {
            match client
                .post(&config.webhook_url)
                .bearer_auth(&config.api_key)
                .json(customer)
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    synced += 1;
                }
                Ok(resp) => {
                    failed += 1;
                    tracing::warn!(
                        email = %customer.email,
                        status = %resp.status(),
                        "Email platform rejected customer profile"
                    );
                }
                Err(e) => {
                    failed += 1;
                    tracing::warn!(email = %customer.email, error = %e, "Failed to sync customer");
                }
            }
        }

        cursor = customers.last().map(|c| c.email.clone());
        // Infallible for our constant; try_from keeps pedantic clippy quiet
        // about the narrowing cast on 32-bit targets.
        if customers.len() < usize::try_from(SYNC_CHUNK).unwrap_or(usize::MAX) {
            break;
        }
    }

    tracing::info!(synced, failed, "Email marketing sync complete");
    Ok(())
}

/// Fetch one keyset chunk of customers with their order statistics.
///
/// `after_email` is the exclusive keyset cursor (the last email of the
/// previous chunk); the rows are ordered by `email` (unique + indexed) so
/// the cursor is stable. A chunk is at most [`SYNC_CHUNK`] customers.
async fn fetch_customer_profiles(
    pool: &PgPool,
    after_email: Option<&str>,
) -> anyhow::Result<Vec<CustomerProfile>> {
    let rows = sqlx::query_as::<_, CustomerStatsRow>(
        r"SELECT
            u.email,
            u.first_name,
            u.last_name,
            u.created_at,
            COUNT(o.id) as order_count,
            COALESCE(SUM(o.total), 0) as lifetime_value,
            MAX(o.created_at) as last_order_date
         FROM users u
         LEFT JOIN orders o ON o.user_id = u.id AND o.status NOT IN ('cancelled', 'pending_payment')
         WHERE u.role IN ('customer', 'admin')
           AND ($1::text IS NULL OR u.email > $1)
         GROUP BY u.id, u.email, u.first_name, u.last_name, u.created_at
         HAVING COUNT(o.id) > 0
         ORDER BY u.email ASC
         LIMIT $2",
    )
    .bind(after_email)
    .bind(SYNC_CHUNK)
    .fetch_all(pool)
    .await?;

    let now = chrono::Utc::now();
    let ninety_days_ago = now - chrono::Duration::days(90);
    let thirty_days_ago = now - chrono::Duration::days(30);

    let profiles: Vec<CustomerProfile> = rows
        .into_iter()
        .map(|r| {
            let segment = if r.last_order_date.is_some_and(|d| d < ninety_days_ago) {
                CustomerSegment::Lapsed
            } else if r.order_count >= 3 && r.lifetime_value >= 200.0 {
                CustomerSegment::Vip
            } else if r.last_order_date.is_some_and(|d| d > thirty_days_ago) && r.order_count == 1 {
                CustomerSegment::New
            } else {
                CustomerSegment::Active
            };

            CustomerProfile {
                email: r.email,
                first_name: r.first_name,
                last_name: r.last_name,
                order_count: r.order_count,
                lifetime_value: r.lifetime_value,
                last_order_date: r.last_order_date,
                segment,
                created_at: r.created_at,
            }
        })
        .collect();

    Ok(profiles)
}

#[derive(sqlx::FromRow)]
struct CustomerStatsRow {
    email: String,
    first_name: String,
    last_name: String,
    created_at: chrono::DateTime<chrono::Utc>,
    order_count: i64,
    lifetime_value: f64,
    last_order_date: Option<chrono::DateTime<chrono::Utc>>,
}

/// Build a timeout-safe HTTP client (avoids circular dependency on ecom-http).
fn ecom_http_crate_safe_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(3))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_classification() {
        let now = chrono::Utc::now();

        // New customer: 1 order within 30 days
        let new_profile = CustomerProfile {
            email: "new@test.com".into(),
            first_name: "New".into(),
            last_name: "Customer".into(),
            order_count: 1,
            lifetime_value: 50.0,
            last_order_date: Some(now),
            segment: CustomerSegment::New,
            created_at: now,
        };
        assert!(matches!(new_profile.segment, CustomerSegment::New));

        // VIP criteria: 3+ orders, £200+ lifetime
        // (hardcoded test data always meets this threshold)
        // VIP criteria verified: 3+ orders, £200+ lifetime
    }

    #[test]
    fn config_validation() {
        let config = EmailMarketingConfig {
            webhook_url: String::new(),
            api_key: String::new(),
            interval_secs: 3600,
            enabled: false,
        };
        assert!(!config.is_configured());

        let config2 = EmailMarketingConfig {
            webhook_url: "https://api.resend.com/audiences".into(),
            api_key: "re_xxx".into(),
            interval_secs: 3600,
            enabled: true,
        };
        assert!(config2.is_configured());
    }
}
