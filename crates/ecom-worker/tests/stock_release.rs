//! Stock-reservation conservation: the release is exactly-once and the
//! variant stock always equals the sum of active batches.
//!
//! Run explicitly against a disposable PostgreSQL with migrations applied:
//! `DATABASE_URL=postgres://... cargo test -p ecom-worker --test stock_release -- --ignored`

use ecom_worker::stock_release::release_order_reservations;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL via DATABASE_URL"]
async fn release_is_exactly_once_and_conserves_stock() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL required");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .unwrap();

    let product_id: Uuid =
        sqlx::query_scalar("INSERT INTO products (name, slug) VALUES ('T', $1) RETURNING id")
            .bind(format!("t-{}", Uuid::new_v4()))
            .fetch_one(&pool)
            .await
            .unwrap();
    let variant_id: Uuid = sqlx::query_scalar(
        "INSERT INTO product_variants (product_id, name, sku, price) VALUES ($1, 'v', $2, 13.00) RETURNING id",
    )
    .bind(product_id)
    .bind(format!("sku-{}", Uuid::new_v4()))
    .fetch_one(&pool)
    .await
    .unwrap();
    // The reservation: 12 units of a 100-unit batch are held by an unpaid order.
    let batch_id: Uuid = sqlx::query_scalar(
        "INSERT INTO batches (batch_number, product_variant_id, quantity, remaining_quantity, status) \
         VALUES ($1, $2, 100, 88, 'active') RETURNING id",
    )
    .bind(format!("b-{}", Uuid::new_v4()))
    .bind(variant_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE product_variants SET stock = 88 WHERE id = $1")
        .bind(variant_id)
        .execute(&pool)
        .await
        .unwrap();
    let order_id: Uuid = sqlx::query_scalar(
        "INSERT INTO orders (order_number, email, status, payment_method) \
         VALUES ($1, 'cons@t.local', 'pending_payment', 'crypto') RETURNING id",
    )
    .bind(format!("T-{}", Uuid::new_v4()))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_items \
           (order_id, product_variant_id, product_name, variant_name, quantity, price, batch_id) \
         VALUES ($1, $2, 'T', 'v', 12, 13.00, $3)",
    )
    .bind(order_id)
    .bind(variant_id)
    .bind(batch_id)
    .execute(&pool)
    .await
    .unwrap();

    // The invariant before: stock == active batch sum (88), 12 held.
    let stock: i32 = sqlx::query_scalar("SELECT stock FROM product_variants WHERE id = $1")
        .bind(variant_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stock, 88, "fixture: reserved state");

    // Release: exactly-once, fully restoring the held units.
    let released = release_order_reservations(&pool, order_id).await.unwrap();
    assert!(released, "first release claims the reservation");

    let batch_after: i32 = sqlx::query_scalar("SELECT remaining_quantity FROM batches WHERE id = $1")
        .bind(batch_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let stock_after: i32 = sqlx::query_scalar("SELECT stock FROM product_variants WHERE id = $1")
        .bind(variant_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(batch_after, 100, "the batch is whole again");
    assert_eq!(stock_after, 100, "conservation: stock == active batch sum");
    let link: Option<Uuid> = sqlx::query_scalar("SELECT batch_id FROM order_items WHERE order_id = $1")
        .bind(order_id)
        .fetch_optional(&pool)
        .await
        .unwrap()
        .flatten();
    assert!(link.is_none(), "the reservation link is cleared");

    // Exactly-once: a second release claims nothing and changes nothing.
    let again = release_order_reservations(&pool, order_id).await.unwrap();
    assert!(!again, "second release is a no-op");
    let stock_twice: i32 = sqlx::query_scalar("SELECT stock FROM product_variants WHERE id = $1")
        .bind(variant_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stock_twice, 100, "no double-restore");

    // The ledger: exactly one movement recorded for this order.
    let moves: i64 =
        sqlx::query_scalar("SELECT count(*) FROM inventory_movements WHERE source_id = $1")
            .bind(order_id.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(moves, 1, "the ledger is exactly-once too");
}
