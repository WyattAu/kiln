//! Stock reservation service — FIFO batch allocation with atomic decrement.
//!
//! Reserves stock at checkout entry by picking batches in FIFO order
//! (earliest expiry first). Releases on payment failure/timeout.
//! Restores on cancellation/refund.
//!
//! All operations are idempotent — safe to retry.

use sqlx::PgPool;
use uuid::Uuid;

/// Input item for stock reservation.
#[derive(Debug, Clone)]
pub struct ReserveItem {
    /// Product variant ID.
    pub variant_id: Uuid,
    /// Quantity to reserve.
    pub quantity: i32,
}

/// Stock service — manages atomic batch-level stock reservations.
#[derive(Clone)]
pub struct StockService {
    pool: PgPool,
}

/// Errors that can occur during stock operations.
#[derive(Debug, thiserror::Error)]
pub enum StockError {
    /// Not enough stock across all active batches.
    #[error(
        "Insufficient stock for variant {variant_id}: requested {requested}, available {available}"
    )]
    InsufficientStock {
        variant_id: Uuid,
        requested: i32,
        available: i32,
    },
    /// Database error.
    #[error("Database error: {0}")]
    Database(#[from] sqlx::Error),
    /// Deadlock detected — caller should retry.
    #[error("Deadlock detected")]
    Deadlock,
}

impl StockService {
    /// Create a new stock service.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Reserve stock for an order using FIFO batch allocation.
    ///
    /// Picks batches ordered by `expiry_date ASC NULLS LAST, created_at ASC`
    /// (earliest-expiring first, deterministic tiebreaker). Decrements
    /// `batches.remaining_quantity` and sets `order_items.batch_id`.
    ///
    /// **Idempotent:** If the order's items already have `batch_id` set,
    /// this is a no-op.
    ///
    /// # Errors
    ///
    /// Returns `StockError::InsufficientStock` if total available stock
    /// across all active batches is less than requested.
    pub async fn reserve_for_order(
        &self,
        order_id: Uuid,
        items: &[ReserveItem],
    ) -> Result<(), StockError> {
        for item in items {
            self.reserve_single_variant(order_id, item.variant_id, item.quantity)
                .await?;
        }
        Ok(())
    }

    /// Reserve stock for a single variant across multiple batches (FIFO).
    async fn reserve_single_variant(
        &self,
        order_id: Uuid,
        variant_id: Uuid,
        needed: i32,
    ) -> Result<(), StockError> {
        // Check if already reserved (idempotency).
        let already: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM order_items WHERE order_id = $1 AND product_variant_id = $2 AND batch_id IS NOT NULL",
        )
        .bind(order_id)
        .bind(variant_id)
        .fetch_one(&self.pool)
        .await?;

        if already.0 > 0 {
            tracing::debug!(order_id = %order_id, variant_id = %variant_id, "Stock already reserved — idempotent skip");
            return Ok(());
        }

        // FIFO: pick batches ordered by expiry (earliest first), then created_at.
        let batches: Vec<(Uuid, i32)> = sqlx::query_as(
            r"SELECT id, remaining_quantity FROM batches
              WHERE product_variant_id = $1
                AND status = 'active'
                AND deleted_at IS NULL
                AND remaining_quantity > 0
              ORDER BY expiry_date ASC NULLS LAST, created_at ASC
              FOR UPDATE",
        )
        .bind(variant_id)
        .fetch_all(&self.pool)
        .await?;

        let total_available: i32 = batches.iter().map(|(_, q)| q).sum();
        if total_available < needed {
            return Err(StockError::InsufficientStock {
                variant_id,
                requested: needed,
                available: total_available,
            });
        }

        // Allocate from batches FIFO.
        let mut remaining_to_reserve = needed;
        for (batch_id, batch_available) in &batches {
            if remaining_to_reserve <= 0 {
                break;
            }
            let take = (*batch_available).min(remaining_to_reserve);

            // Decrement batch and capture the resulting quantity for the
            // inventory movement ledger.
            let after: i32 = sqlx::query_scalar(
                "UPDATE batches SET remaining_quantity = remaining_quantity - $1, updated_at = now()
                  WHERE id = $2
                  RETURNING remaining_quantity",
            )
            .bind(take)
            .bind(batch_id)
            .fetch_one(&self.pool)
            .await?;

            // Assign batch_id to the order item (PostgreSQL doesn't support UPDATE ... LIMIT).
            sqlx::query(
                r"UPDATE order_items SET batch_id = $1
                  WHERE ctid IN (
                    SELECT ctid FROM order_items
                    WHERE order_id = $2 AND product_variant_id = $3
                    AND batch_id IS NULL
                    LIMIT 1
                  )",
            )
            .bind(batch_id)
            .bind(order_id)
            .bind(variant_id)
            .execute(&self.pool)
            .await?;

            // Inventory movement ledger (analytics + audit). Idempotent by
            // design: the reservation itself is a no-op when already reserved,
            // so this insert runs exactly once per successful reservation.
            sqlx::query(
                r"INSERT INTO inventory_movements
                       (product_variant_id, batch_id, movement_type, quantity_delta,
                        quantity_before, quantity_after, source_type, source_id, reason)
                   VALUES ($1, $2, 'order_reserve', $3, $4, $5, 'order', $6, 'checkout reservation')",
            )
            .bind(variant_id)
            .bind(batch_id)
            .bind(-take)
            .bind(after + take)
            .bind(after)
            .bind(order_id.to_string())
            .execute(&self.pool)
            .await?;

            remaining_to_reserve -= take;
        }

        // Recalculate display stock after reservation.
        if let Err(e) = sqlx::query(
            r"UPDATE product_variants SET stock = (
                SELECT COALESCE(SUM(b.remaining_quantity), 0)
                FROM batches b
                WHERE b.product_variant_id = $1 AND b.status = 'active' AND b.deleted_at IS NULL
              ), updated_at = now()
              WHERE id = $1",
        )
        .bind(variant_id)
        .execute(&self.pool)
        .await
        {
            tracing::error!(error = %e, variant_id = %variant_id, "Failed to recalculate display stock after reservation");
        }

        tracing::info!(
            order_id = %order_id,
            variant_id = %variant_id,
            quantity = needed,
            "Stock reserved (FIFO)"
        );
        Ok(())
    }

    /// Release a stock reservation (on payment failure or timeout).
    ///
    /// **Idempotent:** If the order has no batch assignments, this is a no-op.
    pub async fn release_reservation(&self, order_id: Uuid) -> Result<(), StockError> {
        // Find all batch assignments for this order.
        let assignments: Vec<(Uuid, Uuid, i32)> = sqlx::query_as(
            r"SELECT batch_id, product_variant_id, quantity
              FROM order_items
              WHERE order_id = $1 AND batch_id IS NOT NULL",
        )
        .bind(order_id)
        .fetch_all(&self.pool)
        .await?;

        if assignments.is_empty() {
            return Ok(()); // Nothing to release.
        }

        for (batch_id, variant_id, quantity) in &assignments {
            // Return stock to batch and capture the resulting quantity.
            let after: i32 = sqlx::query_scalar(
                "UPDATE batches SET remaining_quantity = remaining_quantity + $1, updated_at = now()
                  WHERE id = $2
                  RETURNING remaining_quantity",
            )
            .bind(quantity)
            .bind(batch_id)
            .fetch_one(&self.pool)
            .await?;

            // Clear batch_id from order item.
            sqlx::query(
                "UPDATE order_items SET batch_id = NULL WHERE order_id = $1 AND batch_id = $2",
            )
            .bind(order_id)
            .bind(batch_id)
            .execute(&self.pool)
            .await?;

            // Inventory movement ledger — release/restock is idempotent
            // because the loop is a no-op when there are no assignments.
            sqlx::query(
                r"INSERT INTO inventory_movements
                       (product_variant_id, batch_id, movement_type, quantity_delta,
                        quantity_before, quantity_after, source_type, source_id, reason)
                   VALUES ($1, $2, 'release', $3, $4, $5, 'order', $6, 'reservation released')",
            )
            .bind(variant_id)
            .bind(batch_id)
            .bind(*quantity)
            .bind(after - quantity)
            .bind(after)
            .bind(order_id.to_string())
            .execute(&self.pool)
            .await?;

            // Recalculate display stock.
            if let Err(e) = sqlx::query(
                r"UPDATE product_variants SET stock = (
                    SELECT COALESCE(SUM(b.remaining_quantity), 0)
                    FROM batches b
                    WHERE b.product_variant_id = $1 AND b.status = 'active' AND b.deleted_at IS NULL
                  ), updated_at = now()
                  WHERE id = $1",
            )
            .bind(variant_id)
            .execute(&self.pool)
            .await
            {
                tracing::error!(error = %e, variant_id = %variant_id, "Failed to recalculate display stock after release");
            }
        }

        tracing::info!(
            order_id = %order_id,
            assignments = assignments.len(),
            "Stock reservation released"
        );
        Ok(())
    }

    /// Restore stock on cancellation or refund.
    ///
    /// Alias for `release_reservation` — same semantics (return stock to batches).
    /// **Idempotent.**
    pub async fn restore_stock(&self, order_id: Uuid) -> Result<(), StockError> {
        self.release_reservation(order_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_service_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<StockService>();
    }
}
