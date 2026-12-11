//! Live proof that invoice numbers cannot collide.
//!
//! UK VAT law: every invoice carries a unique number. The engine's number
//! is *derived* (`INV-{order_number}`), so uniqueness is inherited from
//! `order_number`'s UNIQUE constraint — but derived is not enforced, and a
//! future bug (a bad import, a manual UPDATE, a non-injective derivation
//! change) would surface as duplicate legal documents with no error
//! anywhere. The partial unique index makes the collision unrepresentable.
//!
//! Requires `DATABASE_URL` on a migrated database (the gate's scratch
//! pgvector). Marked `#[ignore]` like the other live tests — the gate
//! runs it via `--ignored`.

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

async fn cleanup(pool: &PgPool, ids: &[Uuid]) {
    for id in ids {
        let _ = sqlx::query("DELETE FROM orders WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await;
    }
}

/// **Two orders cannot share an invoice number** — the second write fails
/// with a unique violation, and the index serves lookups.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn invoice_numbers_cannot_collide() {
    let pool = pool().await;
    let mut ids = Vec::new();

    let (id_a,): (Uuid,) = sqlx::query_as(
        "INSERT INTO orders (order_number, email, total, invoice_number)
         VALUES ($1, 'inv@test.local', 4200::numeric, $2) RETURNING id",
    )
    .bind(format!("INV-A-{}", Uuid::new_v4()))
    .bind("INV-20261017-DUP")
    .fetch_one(&pool)
    .await
    .expect("first order");
    ids.push(id_a);

    let second = sqlx::query(
        "INSERT INTO orders (order_number, email, total, invoice_number)
         VALUES ($1, 'inv@test.local', 4200::numeric, $2)",
    )
    .bind(format!("INV-B-{}", Uuid::new_v4()))
    .bind("INV-20261017-DUP")
    .execute(&pool)
    .await;

    match second {
        Err(e) => {
            assert!(
                e.as_database_error()
                    .is_some_and(sqlx::error::DatabaseError::is_unique_violation),
                "expected a unique violation, got: {e}"
            );
        }
        Ok(_) => panic!("two orders took the same invoice number — VAT collision"),
    }

    // NULL invoice numbers remain unlimited (uninvoiced orders are the norm).
    let (id_c,): (Uuid,) = sqlx::query_as(
        "INSERT INTO orders (order_number, email, total)
         VALUES ($1, 'inv@test.local', 100::numeric) RETURNING id",
    )
    .bind(format!("INV-C-{}", Uuid::new_v4()))
    .fetch_one(&pool)
    .await
    .expect("NULL-invoice order");
    ids.push(id_c);

    cleanup(&pool, &ids).await;
}

/// **The index serves the lookup** — replacing the plain index with the
/// unique partial one must not strand `invoice_number_for` queries.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn invoice_number_lookup_still_works() {
    let pool = pool().await;
    let invoice = format!("INV-LOOK-{}", Uuid::new_v4());
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO orders (order_number, email, total, invoice_number)
         VALUES ($1, 'inv@test.local', 4200::numeric, $2) RETURNING id",
    )
    .bind(format!("INV-L-{}", Uuid::new_v4()))
    .bind(&invoice)
    .fetch_one(&pool)
    .await
    .expect("insert order");

    let found: (Option<String>,) =
        sqlx::query_as("SELECT invoice_number FROM orders WHERE invoice_number = $1")
            .bind(&invoice)
            .fetch_one(&pool)
            .await
            .expect("lookup");
    assert_eq!(found.0.as_deref(), Some(invoice.as_str()));

    let _ = sqlx::query("DELETE FROM orders WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await;
}
