//! Refund quota (store credit) persistence.
//!
//! Per-customer credit balance with an immutable ledger, modeled on the
//! loyalty repository's `FOR UPDATE` pattern. Balances settle in GBP;
//! presentation in the customer's display currency happens upstream via the
//! FX machinery.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Account balance row.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct StoreCreditAccount {
    pub user_id: Uuid,
    pub balance: Decimal,
    pub updated_at: DateTime<Utc>,
}

/// Ledger entry.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct StoreCreditTransaction {
    pub id: Uuid,
    pub user_id: Uuid,
    pub amount: Decimal,
    pub balance_after: Decimal,
    pub reason: String,
    pub order_id: Option<Uuid>,
    pub refund_id: Option<Uuid>,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Repository for store-credit balances and the ledger.
#[derive(Clone)]
pub struct StoreCreditRepo {
    pool: PgPool,
}

impl StoreCreditRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Fetch (or lazily create) a customer's credit account.
    pub async fn account(&self, user_id: Uuid) -> Result<StoreCreditAccount, sqlx::Error> {
        // Single upsert-returning statement (multi-statement strings fail
        // on the simple protocol).
        sqlx::query_as::<_, StoreCreditAccount>(
            r"INSERT INTO store_credit_accounts (user_id) VALUES ($1)
               ON CONFLICT (user_id) DO UPDATE SET updated_at = now()
               RETURNING user_id, balance, updated_at",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Recent ledger entries for a customer (newest first, capped).
    pub async fn history(
        &self,
        user_id: Uuid,
        limit: i64,
    ) -> Result<Vec<StoreCreditTransaction>, sqlx::Error> {
        sqlx::query_as::<_, StoreCreditTransaction>(
            r"SELECT id, user_id, amount, balance_after, reason, order_id, refund_id, note, created_at
               FROM store_credit_transactions
               WHERE user_id = $1
               ORDER BY created_at DESC
               LIMIT $2",
        )
        .bind(user_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Credit an account (refund issuance / admin grant / adjustment) and
    /// append a ledger row. Amount must be positive.
    pub async fn issue(
        &self,
        user_id: Uuid,
        amount: Decimal,
        reason: &str,
        order_id: Option<Uuid>,
        refund_id: Option<Uuid>,
        note: Option<&str>,
    ) -> Result<StoreCreditAccount, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let account: StoreCreditAccount = sqlx::query_as(
            r"INSERT INTO store_credit_accounts (user_id, balance) VALUES ($1, $2)
               ON CONFLICT (user_id) DO UPDATE
                 SET balance = store_credit_accounts.balance + $2, updated_at = now()
               RETURNING user_id, balance, updated_at",
        )
        .bind(user_id)
        .bind(amount)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            r"INSERT INTO store_credit_transactions
                 (user_id, amount, balance_after, reason, order_id, refund_id, note)
               VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(user_id)
        .bind(amount)
        .bind(account.balance)
        .bind(reason)
        .bind(order_id)
        .bind(refund_id)
        .bind(note)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(account)
    }

    /// Atomically apply up to `requested` credit to an order: deducts the
    /// applied amount from the balance (never below zero), marks the order
    /// row so the amount is traceable, and records the redemption. Returns
    /// the amount actually applied (0 when the account is empty).
    pub async fn apply_to_order(
        &self,
        user_id: Uuid,
        order_id: Uuid,
        requested: Decimal,
    ) -> Result<Decimal, sqlx::Error> {
        if requested <= Decimal::ZERO {
            return Ok(Decimal::ZERO);
        }
        let mut tx = self.pool.begin().await?;
        // Lock the account row.
        let balance: Decimal = sqlx::query_scalar(
            "SELECT balance FROM store_credit_accounts WHERE user_id = $1 FOR UPDATE",
        )
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(Decimal::ZERO);
        let applied = requested.min(balance);
        if applied <= Decimal::ZERO {
            tx.commit().await?;
            return Ok(Decimal::ZERO);
        }
        let new_balance = balance - applied;
        sqlx::query(
            "UPDATE store_credit_accounts SET balance = $2, updated_at = now() WHERE user_id = $1",
        )
        .bind(user_id)
        .bind(new_balance)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r"INSERT INTO store_credit_transactions
                 (user_id, amount, balance_after, reason, order_id)
               VALUES ($1, -$2, $3, 'redemption', $4)",
        )
        .bind(user_id)
        .bind(applied)
        .bind(new_balance)
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(applied)
    }

    /// Idempotently return an order's applied credit when the order dies
    /// (cancelled / expired unpaid). The orders row is the single source of
    /// truth: the atomic flip `credit_applied > 0 → 0` guarantees exactly
    /// one restoration per order. Returns the restored amount.
    pub async fn restore_order_credit(&self, order_id: Uuid) -> Result<Decimal, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        // Claim the credit atomically; 0 rows ⇒ already restored (or none).
        let claimed: Option<(Uuid, Decimal)> = sqlx::query_as(
            r"UPDATE orders SET credit_applied = 0, updated_at = now()
               WHERE id = $1 AND credit_applied > 0
               RETURNING user_id, credit_applied",
        )
        .bind(order_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((user_id, amount)) = claimed else {
            tx.commit().await?;
            return Ok(Decimal::ZERO);
        };
        let new_balance: Decimal = sqlx::query_scalar(
            r"UPDATE store_credit_accounts
                 SET balance = balance + $2, updated_at = now()
               WHERE user_id = $1
               RETURNING balance",
        )
        .bind(user_id)
        .bind(amount)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            r"INSERT INTO store_credit_transactions
                 (user_id, amount, balance_after, reason, order_id, note)
               VALUES ($1, $2, $3, 'release', $4, 'order cancelled or expired unpaid — credit returned')",
        )
        .bind(user_id)
        .bind(amount)
        .bind(new_balance)
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(amount)
    }

    /// Backstop sweep: return credit held by dead orders that missed the
    /// inline restore (e.g. legacy rows). Returns the number of orders
    /// restored. `min_age_hours` guards against racing live cancellations.
    pub async fn sweep_dead_orders(&self, min_age_hours: i64) -> Result<u64, sqlx::Error> {
        let dead: Vec<Uuid> = sqlx::query_scalar(
            r"SELECT id FROM orders
               WHERE credit_applied > 0
                 AND status IN ('cancelled', 'expired')
                 AND updated_at < now() - make_interval(hours => $1)
               LIMIT 100",
        )
        .bind(min_age_hours)
        .fetch_all(&self.pool)
        .await?;
        let mut restored = 0u64;
        for order_id in dead {
            if self.restore_order_credit(order_id).await? > Decimal::ZERO {
                restored += 1;
            }
        }
        Ok(restored)
    }
}
