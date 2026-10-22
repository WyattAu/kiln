//! Live proof for the per-user daily aggregate cap query.
//!
//! FRAUD-POSTURE.md Tier 1 item 3: many agents, each within its own
//! one-time allowance, must not stack unbounded exposure on one
//! customer. The enforcement query is
//! `StripeRepo::count_allowance_payments_for_email_today`; this test
//! pins its three load-bearing properties against the scratch Postgres:
//!
//! 1. Only allowance-marked rows count (the `allowance_session_id`
//!    marker, migration 1790000246).
//! 2. The aggregate identity is the ORDER EMAIL, not the payment row:
//!    a second allowance on a different order for the same email
//!    counts, and the same order email in a different UTC day does not.
//! 3. In-flight rows (`requires_payment_method`, the insert default)
//!    count exactly like succeeded ones, so two concurrent allowances
//!    for one email cannot both pass the cap check.
//!
//! Requires `DATABASE_URL` pointing at a database with the schema
//! applied (the gate's scratch pgvector). Marked `#[ignore]` like the
//! other live tests: `cargo nextest run -p ecom-db --test allowance_cap
//! -- --ignored`.

use ecom_db::repositories::stripe_repo::{CreateStripePayment, StripeRepo};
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

/// A minimal order row; the email is the cap's aggregate identity.
async fn fixture_order(pool: &PgPool, email: &str) -> Uuid {
    let id: (Uuid,) = sqlx::query_as(
        "INSERT INTO orders (order_number, email, total, status)
         VALUES ($1, $2, 42.00, 'paid') RETURNING id",
    )
    .bind(format!("CAP-{}", Uuid::new_v4()))
    .bind(email)
    .fetch_one(pool)
    .await
    .expect("insert order");
    id.0
}

/// An allowance-marked payment row on `order_id`, in `status`
/// (`requires_payment_method` = in-flight, `succeeded` = charged).
async fn allowance_payment(pool: &PgPool, order_id: Uuid, status: &str) -> String {
    let session = format!("cs_test_{}", Uuid::new_v4());
    StripeRepo::new(pool.clone())
        .create(CreateStripePayment {
            order_id,
            payment_intent_id: format!("pi_{}", Uuid::new_v4()),
            client_secret: "cs_secret_test".to_string(),
            amount: 4200,
            currency: "gbp".to_string(),
            allowance_session_id: Some(session.clone()),
        })
        .await
        .expect("insert allowance payment");
    if status != "requires_payment_method" {
        sqlx::query("UPDATE stripe_payments SET status = $1 WHERE order_id = $2")
            .bind(status)
            .bind(order_id)
            .execute(pool)
            .await
            .expect("set status");
    }
    session
}

async fn cleanup(pool: &PgPool, email: &str) {
    let _ = sqlx::query(
        "DELETE FROM stripe_payments WHERE order_id IN (SELECT id FROM orders WHERE email = $1)",
    )
    .bind(email)
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM orders WHERE email = $1")
        .bind(email)
        .execute(pool)
        .await;
}

#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate's chain-tests phase runs it via --ignored"]
async fn allowance_cap_counts_by_email_and_day() {
    let pool = pool().await;
    let repo = StripeRepo::new(pool.clone());
    let email = format!("cap-{}@test.local", Uuid::new_v4());
    cleanup(&pool, &email).await;

    // Empty ledger: the cap query reads zero.
    assert_eq!(
        repo.count_allowance_payments_for_email_today(&email)
            .await
            .expect("count empty"),
        0
    );

    // In-flight allowance on order A: counts (property 3).
    let order_a = fixture_order(&pool, &email).await;
    allowance_payment(&pool, order_a, "requires_payment_method").await;
    assert_eq!(
        repo.count_allowance_payments_for_email_today(&email)
            .await
            .expect("count in-flight"),
        1,
        "an in-flight allowance must occupy the daily slot (concurrent admissions cannot both pass)"
    );

    // Succeeded allowance on order B, same email: counts (property 2).
    let order_b = fixture_order(&pool, &email).await;
    allowance_payment(&pool, order_b, "succeeded").await;
    assert_eq!(
        repo.count_allowance_payments_for_email_today(&email)
            .await
            .expect("count two orders"),
        2,
        "the aggregate is per EMAIL across orders, not per order"
    );

    // A plain (non-allowance) payment does not count (property 1).
    let order_c = fixture_order(&pool, &email).await;
    StripeRepo::new(pool.clone())
        .create(CreateStripePayment {
            order_id: order_c,
            payment_intent_id: format!("pi_{}", Uuid::new_v4()),
            client_secret: "cs_secret_test".to_string(),
            amount: 100,
            currency: "gbp".to_string(),
            allowance_session_id: None,
        })
        .await
        .expect("insert plain payment");
    assert_eq!(
        repo.count_allowance_payments_for_email_today(&email)
            .await
            .expect("count with plain payment"),
        2,
        "unmarked payments are outside the cap's scope"
    );

    // Yesterday's allowance does not count: the window is the UTC day.
    let order_d = fixture_order(&pool, &email).await;
    let session = allowance_payment(&pool, order_d, "succeeded").await;
    sqlx::query(
        "UPDATE stripe_payments SET created_at = now() - interval '26 hours' \
         WHERE allowance_session_id = $1",
    )
    .bind(&session)
    .execute(&pool)
    .await
    .expect("backdate");
    assert_eq!(
        repo.count_allowance_payments_for_email_today(&email)
            .await
            .expect("count after backdate"),
        2,
        "the window is the current UTC day; yesterday's allowance is outside it"
    );

    // A different email's allowances do not count.
    let other = format!("cap-other-{}@test.local", Uuid::new_v4());
    let order_e = fixture_order(&pool, &other).await;
    allowance_payment(&pool, order_e, "succeeded").await;
    assert_eq!(
        repo.count_allowance_payments_for_email_today(&email)
            .await
            .expect("count other email"),
        2,
        "another customer's exposure is their own aggregate"
    );
    cleanup(&pool, &other).await;
    cleanup(&pool, &email).await;
}
