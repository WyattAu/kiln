//! Live proof that order status transitions are lifecycle-checked and
//! race-safe.
//!
//! The order lifecycle machine (`ecom_core::order_status`) defines the
//! allowed transitions; `OrderRepo::update_status_checked` is the
//! enforcement point the webhook paths use. This test drives the
//! enforcement against a real database:
//!
//! 1. the happy path lands (pending → paid → processing → shipped →
//!    delivered),
//! 2. a backward transition is refused,
//! 3. a terminal state is refused,
//! 4. two concurrent transitions from one state — exactly one lands.
//!
//! Requires `DATABASE_URL` on a migrated database (the gate's scratch
//! pgvector). Marked `#[ignore]` like the other live tests — the gate
//! runs it via `--ignored`.

use ecom_core::order_status::OrderStatus;
use ecom_db::repositories::order_repo::OrderRepo;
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

async fn fixture_order(pool: &PgPool) -> Uuid {
    let id: (Uuid,) = sqlx::query_as(
        "INSERT INTO orders (order_number, email, total, status)
         VALUES ($1, 'lifecycle@test.local', 4200::numeric, 'pending_payment')
         RETURNING id",
    )
    .bind(format!("LIFE-{}", Uuid::new_v4()))
    .fetch_one(pool)
    .await
    .expect("insert order");
    id.0
}

async fn cleanup(pool: &PgPool, order_id: Uuid) {
    let _ = sqlx::query("DELETE FROM orders WHERE id = $1")
        .bind(order_id)
        .execute(pool)
        .await;
}

async fn status_of(pool: &PgPool, order_id: Uuid) -> String {
    let (s,): (String,) = sqlx::query_as("SELECT status::text FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .expect("status");
    s
}

/// **The happy path lands**: every canonical fulfilment transition is
/// admitted, in order, by the checked update.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn the_happy_path_lands() {
    let pool = pool().await;
    let repo = OrderRepo::new(pool.clone());
    let order_id = fixture_order(&pool).await;

    let steps = [
        (OrderStatus::Paid, "paid"),
        (OrderStatus::Processing, "processing"),
        (OrderStatus::Shipped, "shipped"),
        (OrderStatus::Delivered, "delivered"),
    ];
    for (to, name) in steps {
        let landed = repo
            .update_status_checked(order_id, to)
            .await
            .expect("checked result");
        assert!(landed, "transition to {name} must land on the happy path");
    }
    assert_eq!(status_of(&pool, order_id).await, "delivered");
    cleanup(&pool, order_id).await;
}

/// **A backward transition is refused**: after shipping, a late payment
/// confirmation cannot drag the order back to paid.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn a_backward_transition_is_refused() {
    let pool = pool().await;
    let repo = OrderRepo::new(pool.clone());
    let order_id = fixture_order(&pool).await;

    for to in [
        OrderStatus::Paid,
        OrderStatus::Processing,
        OrderStatus::Shipped,
    ] {
        assert!(
            repo.update_status_checked(order_id, to)
                .await
                .expect("checked result"),
            "forward walk must land"
        );
    }
    assert_eq!(status_of(&pool, order_id).await, "shipped");

    // The late-confirmation attempt the Bacs/PayPal webhooks now defend:
    let relanded = repo
        .update_status_checked(order_id, OrderStatus::Paid)
        .await
        .expect("checked result");
    assert!(
        !relanded,
        "shipped -> paid must be refused by the lifecycle"
    );
    assert_eq!(status_of(&pool, order_id).await, "shipped");
    cleanup(&pool, order_id).await;
}

/// **A terminal state is refused**: a cancelled order accepts nothing.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn a_terminal_state_accepts_nothing() {
    let pool = pool().await;
    let repo = OrderRepo::new(pool.clone());
    let order_id = fixture_order(&pool).await;

    assert!(
        repo.update_status_checked(order_id, OrderStatus::Cancelled)
            .await
            .expect("checked result"),
        "pending -> cancelled is the customer cancel path"
    );
    for to in [
        OrderStatus::Paid,
        OrderStatus::Processing,
        OrderStatus::Shipped,
        OrderStatus::Delivered,
        OrderStatus::Refunded,
        OrderStatus::UnderReview,
    ] {
        assert!(
            !repo
                .update_status_checked(order_id, to)
                .await
                .expect("checked result"),
            "cancelled must refuse {to:?}"
        );
    }
    assert_eq!(status_of(&pool, order_id).await, "cancelled");
    cleanup(&pool, order_id).await;
}

/// **Two concurrent transitions from one state: exactly one lands.**
///
/// The race the checked update exists for: two writers see the same
/// current status; the row lock + `WHERE status = $current` claim admit
/// one and refuse the other — no lost update, no double transition.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn concurrent_transitions_admit_exactly_one() {
    let pool = pool().await;
    let repo = OrderRepo::new(pool.clone());
    let order_id = fixture_order(&pool).await;

    // Duplicate webhook delivery — the exact scenario the checked update
    // exists for: two simultaneous paid-markings of one pending order.
    // The row lock serializes them; the loser re-reads the committed
    // `paid` and `paid -> paid` is not a table edge, so it is refused.
    let (a, b) = tokio::join!(
        repo.update_status_checked(order_id, OrderStatus::Paid),
        repo.update_status_checked(order_id, OrderStatus::Paid),
    );
    let landed = usize::from(a.expect("first result")) + usize::from(b.expect("second result"));
    assert_eq!(
        landed, 1,
        "two concurrent paid-markings of one pending order: exactly one may land"
    );
    assert_eq!(status_of(&pool, order_id).await, "paid");
    cleanup(&pool, order_id).await;
}

/// **Divergent racers serialize, and each landed transition was legal at
/// its own write time.**
///
/// Cancel and paid are not mutually exclusive *by state* (paid ->
/// cancelled is a table edge), so this is not first-write-wins: the loser
/// of the lock re-checks against the winner's committed state and
/// proceeds only when that state still admits it. The invariant is that
/// the final status is always a state some legal path reached.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn divergent_racers_serialize_legally() {
    let pool = pool().await;
    let repo = OrderRepo::new(pool.clone());
    let order_id = fixture_order(&pool).await;

    let (cancel, paid) = tokio::join!(
        repo.update_status_checked(order_id, OrderStatus::Cancelled),
        repo.update_status_checked(order_id, OrderStatus::Paid),
    );
    let _ = (cancel.expect("cancel result"), paid.expect("paid result"));
    let final_status = status_of(&pool, order_id).await;
    assert!(
        final_status == "cancelled" || final_status == "paid",
        "final status must be a state some legal path reached, got {final_status}"
    );
    cleanup(&pool, order_id).await;
}

/// **A missing order is refused**, not fabricated.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn a_missing_order_is_refused() {
    let pool = pool().await;
    let repo = OrderRepo::new(pool.clone());
    let ghost = Uuid::new_v4();
    assert!(
        !repo
            .update_status_checked(ghost, OrderStatus::Paid)
            .await
            .expect("checked result"),
        "no order, no transition"
    );
}
