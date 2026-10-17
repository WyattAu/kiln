//! Live proof that refund admission cannot be raced past.
//!
//! The over-refund invariant — refunds against one order never exceed what
//! was captured — used to rest on a read-then-write in the route: two
//! concurrent requests each read the same committed total, each passed the
//! check, each inserted. `RefundRepo::create_capped` closes that with a
//! per-order advisory lock and an in-transaction re-check; this test drives
//! exactly that race with two real connections against the scratch
//! Postgres.
//
//! Requires `DATABASE_URL` pointing at a database with the schema applied
//! (the gate's scratch pgvector). Marked `#[ignore]` like the other live
//! tests — run with `cargo nextest run -p ecom-db --test refund_caps --
//! --ignored`.

use ecom_db::repositories::refund_repo::RefundRepo;
use rust_decimal::Decimal;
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

/// A minimal paid order: `refunds.order_id` references it, and `total` is
/// the captured amount the cap is measured against.
async fn fixture_order(pool: &PgPool, total: Decimal) -> Uuid {
    let id: (Uuid,) = sqlx::query_as(
        "INSERT INTO orders (order_number, email, total, status)
         VALUES ($1, 'race@test.local', $2, 'paid') RETURNING id",
    )
    .bind(format!("RACE-{}", Uuid::new_v4()))
    .bind(total)
    .fetch_one(pool)
    .await
    .expect("insert order");
    id.0
}

async fn cleanup(pool: &PgPool, order_id: Uuid) {
    let _ = sqlx::query("DELETE FROM refunds WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM orders WHERE id = $1")
        .bind(order_id)
        .execute(pool)
        .await;
}

/// **Two concurrent refunds that together exceed the captured total: exactly
/// one is admitted.**
///
/// This is the race the old check-then-write lost. The loser blocks on the
/// per-order advisory lock, and READ COMMITTED gives its re-check a fresh
/// snapshot that includes the winner's committed insert.
///
/// Isolation caveat, stated because it is load-bearing: the guarantee needs
/// READ COMMITTED (the Postgres default). Under REPEATABLE READ the loser's
/// snapshot predates the winner and both would be admitted — a different
/// isolation level would need a serialization retry, not this lock.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn concurrent_refunds_cannot_exceed_the_captured_total() {
    let pool = pool().await;
    let repo = RefundRepo::new(pool.clone());
    let captured = Decimal::new(10_000, 2); // £100.00
    let order_id = fixture_order(&pool, captured).await;

    let (a, b) = tokio::join!(
        repo.create_capped(order_id, None, Decimal::new(6000, 2), "race-a", captured),
        repo.create_capped(order_id, None, Decimal::new(6000, 2), "race-b", captured),
    );
    let admitted = usize::from(a.expect("first result").is_some())
        + usize::from(b.expect("second result").is_some());
    assert_eq!(
        admitted, 1,
        "exactly one of two concurrent 60% refunds against 100% captured may land"
    );

    let committed = repo.sum_refundable_by_order(order_id).await.expect("sum");
    assert!(
        committed <= captured,
        "committed refunds {committed} exceeded captured {captured}"
    );
    cleanup(&pool, order_id).await;
}

/// **Sequential partials inside the cap both land** — the cap must not
/// refuse a legitimate split refund.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn sequential_partials_within_the_cap_both_land() {
    let pool = pool().await;
    let repo = RefundRepo::new(pool.clone());
    let captured = Decimal::new(10_000, 2); // £100.00
    let order_id = fixture_order(&pool, captured).await;

    let first = repo
        .create_capped(order_id, None, Decimal::new(4000, 2), "first", captured)
        .await
        .expect("first result");
    let second = repo
        .create_capped(order_id, None, Decimal::new(6000, 2), "second", captured)
        .await
        .expect("second result");
    assert!(first.is_some(), "40 against 100 captured is admissible");
    assert!(
        second.is_some(),
        "60 after 40 exactly fills the captured total"
    );

    let committed = repo.sum_refundable_by_order(order_id).await.expect("sum");
    assert_eq!(committed, captured, "the two partials exactly consume it");
    cleanup(&pool, order_id).await;
}

/// **The penny after a full refund is refused** — the ledger's own rule,
/// enforced by the transaction rather than by the route's good manners.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn the_penny_after_a_full_refund_is_refused() {
    let pool = pool().await;
    let repo = RefundRepo::new(pool.clone());
    let captured = Decimal::new(4200, 2); // £42.00
    let order_id = fixture_order(&pool, captured).await;

    assert!(
        repo.create_capped(order_id, None, captured, "full", captured)
            .await
            .expect("full result")
            .is_some()
    );
    let penny = repo
        .create_capped(order_id, None, Decimal::new(1, 2), "penny", captured)
        .await
        .expect("penny result");
    assert!(
        penny.is_none(),
        "one penny above the captured total is refused"
    );
    cleanup(&pool, order_id).await;
}

/// **Rejected refunds do not consume the balance** — a rejected request
/// frees the amount, matching the sum's `status NOT IN (...)` filter on
/// both sides of the cap.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn a_rejected_refund_frees_the_balance_again() {
    let pool = pool().await;
    let repo = RefundRepo::new(pool.clone());
    let captured = Decimal::new(10_000, 2); // £100.00
    let order_id = fixture_order(&pool, captured).await;

    let first = repo
        .create_capped(
            order_id,
            None,
            Decimal::new(10_000, 2),
            "the whole thing",
            captured,
        )
        .await
        .expect("first result")
        .expect("the whole captured total is admissible");
    assert!(
        repo.create_capped(order_id, None, Decimal::new(1, 2), "blocked", captured)
            .await
            .expect("blocked result")
            .is_none()
    );

    sqlx::query("UPDATE refunds SET status = 'rejected' WHERE id = $1")
        .bind(first)
        .execute(&pool)
        .await
        .expect("reject");

    assert!(
        repo.create_capped(order_id, None, captured, "again", captured)
            .await
            .expect("retry result")
            .is_some(),
        "a rejected refund must not hold the balance hostage"
    );
    cleanup(&pool, order_id).await;
}
