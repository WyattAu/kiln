//! Database-backed concurrency tests for financial state transitions.
//!
//! Run explicitly with:
//! `DATABASE_URL=postgres://... cargo test -p ecom-worker --test financial_concurrency -- --ignored`

use std::env;

use ecom_worker::stock_release::release_order_reservations;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

async fn test_pool(schema: &str) -> sqlx::PgPool {
    let database_url = env::var("DATABASE_URL").expect("DATABASE_URL is required");
    PgPoolOptions::new()
        .max_connections(8)
        .after_connect({
            let schema = schema.to_owned();
            move |connection, _meta| {
                let schema = schema.clone();
                Box::pin(async move {
                    sqlx::query(&format!("SET search_path TO {schema}"))
                        .execute(&mut *connection)
                        .await?;
                    Ok(())
                })
            }
        })
        .connect(&database_url)
        .await
        .expect("connect test database")
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database via DATABASE_URL"]
#[allow(clippy::too_many_lines)]
async fn concurrent_stock_release_claims_reservation_once() {
    let schema = format!("financial_test_{}", Uuid::new_v4().simple());
    let database_url = env::var("DATABASE_URL").expect("DATABASE_URL is required");
    let admin = PgPoolOptions::new()
        .max_connections(2)
        .connect(&database_url)
        .await
        .expect("connect test database");

    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await
        .expect("create isolated schema");

    for statement in [
        format!(
            "CREATE TABLE {schema}.product_variants (\
            id UUID PRIMARY KEY,
            stock INTEGER NOT NULL,
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
        ),
        format!(
            "CREATE TABLE {schema}.batches (\
            id UUID PRIMARY KEY,
            product_variant_id UUID NOT NULL,
            remaining_quantity INTEGER NOT NULL,
            status TEXT NOT NULL,
            deleted_at TIMESTAMPTZ,
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
        ),
        format!(
            "CREATE TABLE {schema}.order_items (\
            id UUID PRIMARY KEY,
            order_id UUID NOT NULL,
            product_variant_id UUID NOT NULL,
            quantity INTEGER NOT NULL,
            batch_id UUID
        )"
        ),
    ] {
        sqlx::query(&statement)
            .execute(&admin)
            .await
            .expect("create isolated table");
    }

    let pool = test_pool(&schema).await;
    let order_id = Uuid::new_v4();
    let variant_id = Uuid::new_v4();
    let batch_id = Uuid::new_v4();
    sqlx::query("INSERT INTO product_variants (id, stock) VALUES ($1, $2)")
        .bind(variant_id)
        .bind(0_i32)
        .execute(&pool)
        .await
        .expect("insert variant");
    sqlx::query(
        "INSERT INTO batches (id, product_variant_id, remaining_quantity, status) VALUES ($1, $2, $3, 'active')",
    )
    .bind(batch_id)
    .bind(variant_id)
    .bind(5_i32)
    .execute(&pool)
    .await
    .expect("insert batch");
    sqlx::query(
        "INSERT INTO order_items (id, order_id, product_variant_id, quantity, batch_id) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(Uuid::new_v4())
    .bind(order_id)
    .bind(variant_id)
    .bind(2_i32)
    .bind(batch_id)
    .execute(&pool)
    .await
    .expect("insert reservation");

    let (first, second) = tokio::join!(
        release_order_reservations(&pool, order_id),
        release_order_reservations(&pool, order_id),
    );
    let results = [
        first.expect("first release"),
        second.expect("second release"),
    ];
    assert_eq!(results.iter().filter(|claimed| **claimed).count(), 1);

    let (remaining,): (i32,) =
        sqlx::query_as("SELECT remaining_quantity FROM batches WHERE id = $1")
            .bind(batch_id)
            .fetch_one(&pool)
            .await
            .expect("read batch");
    assert_eq!(remaining, 7, "reservation must be restored exactly once");

    let (batch,): (Option<Uuid>,) =
        sqlx::query_as("SELECT batch_id FROM order_items WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&pool)
            .await
            .expect("read order item");
    assert!(batch.is_none());

    pool.close().await;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await
        .expect("drop isolated schema");
}
