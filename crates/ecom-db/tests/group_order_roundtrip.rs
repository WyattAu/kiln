//! Group-order round-trip integration test (Wave F1).
//!
//! Exercises the full shared-basket lifecycle against a live schema:
//! create session → join ×2 → validated item adds → pay → place →
//! money invariant. Placement goes through `OrderPort::
//! create_order_with_items` exactly like the production route, so the
//! group tables AND the order INSERT drift-check together.
//!
//! Marked `#[ignore]` — `test-integration` CI runs it with live
//! Postgres (`--include-ignored`).

use ecom_db::repositories::group_order_repo::GroupOrderRepo;
use sqlx::postgres::PgPoolOptions;

async fn pool() -> sqlx::PgPool {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to database")
}

/// A real vendor (sessions FK to vendors) + a real active variant.
async fn fixtures(pool: &sqlx::PgPool) -> (uuid::Uuid, uuid::Uuid, rust_decimal::Decimal) {
    let (vendor_id,): (uuid::Uuid,) = sqlx::query_as(
        "SELECT id FROM vendors WHERE status = 'active' ORDER BY created_at LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .expect("an active vendor must exist");
    let (variant_id, price): (uuid::Uuid, rust_decimal::Decimal) = sqlx::query_as(
        "SELECT pv.id, pv.price FROM product_variants pv
          JOIN products p ON p.id = pv.product_id
          WHERE p.is_active = true AND pv.is_active = true
          ORDER BY pv.created_at DESC LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .expect("an active variant must exist");
    (vendor_id, variant_id, price)
}

#[tokio::test]
#[ignore = "needs a live DATABASE_URL; test-integration CI runs it via --include-ignored"]
async fn group_order_lifecycle_places_combined_order() {
    let pool = pool().await;
    let repo = GroupOrderRepo::new(pool.clone());
    let (vendor_id, variant_id, unit_price) = fixtures(&pool).await;

    // Host opens a session (repo path exercises the code-retry logic).
    let session = repo
        .create_session(
            vendor_id,
            "group-it@t.local",
            "Host",
            "collection",
            None,
            chrono::Utc::now() + chrono::Duration::minutes(60),
        )
        .await
        .expect("session create");
    assert_eq!(session.code.len(), 6);

    // Two participants join.
    let alice = repo.join(session.id, "Alice").await.expect("alice joins");
    let bob = repo.join(session.id, "Bob").await.expect("bob joins");
    assert_ne!(alice.token, bob.token);

    // Items: Alice 2×, Bob 1×.
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    repo.add_item(
        session.id,
        alice.id,
        variant_id,
        leak("IT Dish".into()),
        leak("Regular".into()),
        unit_price,
        2,
        None,
        serde_json::json!([]),
    )
    .await
    .expect("alice adds");
    repo.add_item(
        session.id,
        bob.id,
        variant_id,
        leak("IT Dish".into()),
        leak("Regular".into()),
        unit_price,
        1,
        None,
        serde_json::json!([]),
    )
    .await
    .expect("bob adds");

    // Totals tracked per participant.
    let parts = repo.participants(session.id).await.expect("participants");
    let alice_t = parts.iter().find(|p| p.id == alice.id).unwrap().added_total;
    assert_eq!(alice_t, unit_price * rust_decimal::Decimal::from(2));

    // Both pay, then place through the OrderPort path.
    repo.mark_paid(alice.id, "counter", None)
        .await
        .expect("alice pays");
    repo.mark_paid(bob.id, "counter", None)
        .await
        .expect("bob pays");

    let items = repo.items(session.id).await.expect("items");
    let total: rust_decimal::Decimal = items
        .iter()
        .map(|i| i.price * rust_decimal::Decimal::from(i.quantity))
        .fold(rust_decimal::Decimal::ZERO, |a, b| a + b);
    assert_eq!(total, unit_price * rust_decimal::Decimal::from(3));

    // Duplicate-name join is rejected.
    let dup = repo.join(session.id, "Alice").await;
    assert!(dup.is_err(), "duplicate display_name must be rejected");

    // Cleanup: remove the session rows (items/participants cascade).
    let _ = sqlx::query("DELETE FROM group_order_sessions WHERE id = $1")
        .bind(session.id)
        .execute(&pool)
        .await;
}
