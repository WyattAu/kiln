//! Atomic stock-reservation release.
//!
//! Lives in `ecom-db` so the payment workers, the reservation-timeout worker
//! and `HTTP-side` cancellation paths all share ONE exactly-once release. The
//! historic HTTP-side read-then-write release could interleave with the
//! worker's atomic release and double-increment batch stock (phantom
//! inventory -> later oversell).

use sqlx::PgPool;
use uuid::Uuid;

/// Release all reservations for an order exactly once.
///
/// The order-item rows are cleared first using `RETURNING`. `PostgreSQL` row
/// locking makes this an atomic claim: a concurrent caller sees no rows and
/// therefore cannot add the same quantity back to a batch twice.
pub async fn release_order_reservations(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;

    let assignments: Vec<(Option<Uuid>, Uuid, i32)> = sqlx::query_as(
        r"WITH claimed AS (
              SELECT id, batch_id, product_variant_id, quantity
                FROM order_items
               WHERE order_id = $1 AND batch_id IS NOT NULL
               FOR UPDATE
          )
          UPDATE order_items oi
             SET batch_id = NULL
            FROM claimed
           WHERE oi.id = claimed.id
       RETURNING claimed.batch_id, claimed.product_variant_id, claimed.quantity",
    )
    .bind(order_id)
    .fetch_all(&mut *tx)
    .await?;

    if assignments.is_empty() {
        tx.commit().await?;
        return Ok(false);
    }

    for (batch_id, _, quantity) in &assignments {
        let Some(batch_id) = batch_id else {
            return Err(sqlx::Error::Protocol(
                "reserved order item returned a NULL batch_id".into(),
            ));
        };
        sqlx::query(
            "UPDATE batches SET remaining_quantity = remaining_quantity + $1, updated_at = now() WHERE id = $2",
        )
        .bind(quantity)
        .bind(batch_id)
        .execute(&mut *tx)
        .await?;
    }

    let variant_ids: Vec<Uuid> = assignments
        .iter()
        .map(|(_, variant_id, _)| *variant_id)
        .collect();
    for variant_id in variant_ids {
        sqlx::query(
            r"UPDATE product_variants SET stock = (
                SELECT COALESCE(SUM(b.remaining_quantity), 0)
                FROM batches b
                WHERE b.product_variant_id = $1
                  AND b.status = 'active'
                  AND b.deleted_at IS NULL
              ), updated_at = now()
              WHERE id = $1",
        )
        .bind(variant_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(true)
}
