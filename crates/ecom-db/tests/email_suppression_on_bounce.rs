//! Live proof that a bounce or spam complaint suppresses the recipient.
//!
//! The Resend webhook matches events by provider id, and the payload never
//! carries the address, so `email_log` is the only source of the recipient to
//! suppress. This test drives the same repo sequence the handler runs —
//! `update_delivery_status` → `recipient_for_provider_id` → `suppress` — for a
//! `bounced` event, and proves the `delivered` path leaves
//! `email_suppressions` untouched.
//!
//! Requires `DATABASE_URL` pointing at a database with the schema applied.
//! Marked `#[ignore]` like the other live tests — run with
//! `cargo nextest run -p ecom-db --test email_suppression_on_bounce -- --ignored`.

use ecom_db::repositories::campaign_repo::{CampaignRecipient, CampaignRepo};
use ecom_db::repositories::email_log_repo::{EmailLogRepo, InsertEmailLog};
use ecom_db::repositories::email_suppression_repo::EmailSuppressionRepo;
use sqlx::postgres::{PgPool, PgPoolOptions};
use uuid::Uuid;

async fn pool() -> PgPool {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    PgPoolOptions::new()
        .max_connections(5)
        .connect(&url)
        .await
        .expect("connect")
}

/// Record a sent email the way the send path does: the provider id lands in
/// `message_id`, which is what the webhook later matches on.
async fn log_sent_mail(pool: &PgPool, provider_id: &str, recipient: &str) {
    EmailLogRepo::new(pool.clone())
        .insert(InsertEmailLog {
            message_id: Some(provider_id.to_string()),
            template_name: "webhook_suppression_test".to_string(),
            recipient: recipient.to_string(),
            subject: "suppression test".to_string(),
            order_id: None,
            status: "sent".to_string(),
            error_message: None,
            metadata: None,
            html_body: None,
        })
        .await
        .expect("insert email_log");
}

async fn suppression_rows(pool: &PgPool, email: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM email_suppressions WHERE lower(email) = lower($1)")
        .bind(email)
        .fetch_one(pool)
        .await
        .expect("count suppressions")
}

async fn cleanup(pool: &PgPool, emails: &[String], provider_ids: &[String], user_id: Uuid) {
    for email in emails {
        let _ = sqlx::query("DELETE FROM email_suppressions WHERE lower(email) = lower($1)")
            .bind(email)
            .execute(pool)
            .await;
    }
    for provider_id in provider_ids {
        let _ = sqlx::query("DELETE FROM email_log WHERE message_id = $1")
            .bind(provider_id)
            .execute(pool)
            .await;
    }
    let _ = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(pool)
        .await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL via DATABASE_URL"]
async fn bounce_suppresses_recipient_and_delivered_does_not() {
    let pool = pool().await;
    let logs = EmailLogRepo::new(pool.clone());
    let suppressions = EmailSuppressionRepo::new(pool.clone());

    let tag = Uuid::new_v4();
    // Mixed case on purpose: `email_log.recipient` keeps the address as typed,
    // and the stored suppression must still exclude the lowercased audience
    // address.
    let bounced = format!("Bounce.Target+{tag}@Example.COM");
    let delivered = format!("Delivered.Target+{tag}@Example.COM");
    let bounced_id = format!("msg-bounce-{tag}");
    let delivered_id = format!("msg-delivered-{tag}");

    // A consented marketing recipient, so the audience query can be exercised.
    let user_id: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, password_hash, role, first_name, last_name)
         VALUES ($1, 'x', 'customer', 'T', 'T') RETURNING id",
    )
    .bind(&bounced)
    .fetch_one(&pool)
    .await
    .expect("insert user");
    sqlx::query(
        "UPDATE notification_preferences SET marketing_promotional = true WHERE user_id = $1",
    )
    .bind(user_id)
    .execute(&pool)
    .await
    .expect("enable marketing");

    let audience = CampaignRepo::new(pool.clone());
    let before: Vec<CampaignRecipient> = audience
        .marketing_recipients("all")
        .await
        .expect("audience before");
    assert!(
        before.iter().any(|r| r.email == bounced),
        "fixture user must start out in the marketing audience"
    );

    log_sent_mail(&pool, &bounced_id, &bounced).await;
    log_sent_mail(&pool, &delivered_id, &delivered).await;

    // 1. Bounced: the log row is updated as before, and the recipient read
    //    back from that row is suppressed.
    let updated = logs
        .update_delivery_status(&bounced_id, "bounced", Some("mailbox does not exist"))
        .await
        .expect("update bounced");
    assert_eq!(updated, 1, "bounce must match the logged row");

    let recipient = logs
        .recipient_for_provider_id(&bounced_id)
        .await
        .expect("lookup recipient")
        .expect("matched row carries a recipient");
    assert_eq!(recipient, bounced);

    suppressions
        .suppress(&recipient)
        .await
        .expect("suppress bounced address");
    assert_eq!(suppression_rows(&pool, &bounced).await, 1);

    // Re-running the same event must not duplicate the row (Resend retries).
    suppressions
        .suppress(&recipient)
        .await
        .expect("suppress is idempotent");
    assert_eq!(suppression_rows(&pool, &bounced).await, 1);

    // Stored canonical form: lowercase, so case-insensitive readers and
    // exact-match readers agree.
    let stored: String =
        sqlx::query_scalar("SELECT email FROM email_suppressions WHERE lower(email) = lower($1)")
            .bind(&bounced)
            .fetch_one(&pool)
            .await
            .expect("stored suppression");
    assert_eq!(stored, bounced.to_lowercase());

    // 2. Delivered: status recorded, address NOT suppressed.
    let updated = logs
        .update_delivery_status(&delivered_id, "delivered", None)
        .await
        .expect("update delivered");
    assert_eq!(updated, 1, "delivery must match the logged row");
    assert_eq!(
        suppression_rows(&pool, &delivered).await,
        0,
        "a delivered event must never suppress the address"
    );

    // 3. The real campaign audience now skips the bounced address.
    let after: Vec<CampaignRecipient> = audience
        .marketing_recipients("all")
        .await
        .expect("audience after");
    assert!(
        !after.iter().any(|r| r.email == bounced),
        "suppressed address must be excluded from the marketing audience"
    );
    assert!(
        after.iter().any(|r| r.email == delivered),
        "delivered address must stay in the audience"
    );

    cleanup(
        &pool,
        &[bounced, delivered],
        &[bounced_id, delivered_id],
        user_id,
    )
    .await;
}
