//! Repository for the `loyalty_accounts` and `loyalty_transactions` tables.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `loyalty_accounts` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct LoyaltyAccountRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub points_balance: i32,
    pub lifetime_points: i32,
    pub tier: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Database row for the `loyalty_transactions` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct LoyaltyTxRow {
    pub id: Uuid,
    pub account_id: Uuid,
    pub order_id: Option<Uuid>,
    pub points: i32,
    pub reason: String,
    pub balance_after: i32,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Repository for loyalty-account database operations.
#[derive(Clone)]
pub struct LoyaltyRepo {
    pool: PgPool,
}

impl LoyaltyRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Get or create the loyalty account for a user.
    pub async fn get_or_create(&self, user_id: Uuid) -> Result<LoyaltyAccountRow, sqlx::Error> {
        // Try to fetch existing
        if let Some(row) = sqlx::query_as::<_, LoyaltyAccountRow>(
            "SELECT * FROM loyalty_accounts WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?
        {
            return Ok(row);
        }
        // Create new (single statement: prepared queries cannot contain
        // multiple commands — the old INSERT;SELECT form 500'd on every
        // fresh user). The no-op DO UPDATE makes concurrent first-touches
        // race-safe and RETURNING hands back the row either way.
        sqlx::query_as::<_, LoyaltyAccountRow>(
            r"INSERT INTO loyalty_accounts (user_id)
             VALUES ($1)
             ON CONFLICT (user_id) DO UPDATE
               SET updated_at = loyalty_accounts.updated_at
             RETURNING *",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Award points for an order. Idempotent — returns existing if already awarded.
    pub async fn award_for_order(
        &self,
        user_id: Uuid,
        order_id: Uuid,
        points: i32,
    ) -> Result<LoyaltyTxRow, sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        // Check if already awarded for this order
        let existing: Option<(Uuid,)> = sqlx::query_as(
            "SELECT id FROM loyalty_transactions WHERE order_id = $1 AND points > 0",
        )
        .bind(order_id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((tx_id,)) = existing {
            tx.commit().await?;
            return sqlx::query_as::<_, LoyaltyTxRow>(
                "SELECT * FROM loyalty_transactions WHERE id = $1",
            )
            .bind(tx_id)
            .fetch_one(&self.pool)
            .await;
        }

        // Ensure the account exists first: the payment pipeline calls award
        // directly, and a first purchase must not silently lose points just
        // because no account row exists yet. Same race-safe single-statement
        // upsert as get_or_create, then lock the row for the balance math.
        sqlx::query_as::<_, LoyaltyAccountRow>(
            r"INSERT INTO loyalty_accounts (user_id)
             VALUES ($1)
             ON CONFLICT (user_id) DO UPDATE
               SET updated_at = loyalty_accounts.updated_at
             RETURNING *",
        )
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
        let account = sqlx::query_as::<_, LoyaltyAccountRow>(
            "SELECT * FROM loyalty_accounts WHERE user_id = $1 FOR UPDATE",
        )
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;

        // Tier earn multiplier (Wave F5): higher tiers earn faster. The
        // multiplier is at most 1.5, so an extreme balance can exceed the i32
        // range: clamp explicitly instead of relying on the saturating cast.
        let scaled = (f64::from(points) * Self::tier_multiplier(&account.tier)).round();
        #[allow(clippy::cast_possible_truncation)]
        let points = scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
        let new_balance = account.points_balance + points;
        let new_lifetime = account.lifetime_points + points;
        let expiry = Utc::now()
            + chrono::Duration::try_days(365).unwrap_or_else(|| chrono::Duration::days(365));

        // Update account balance
        sqlx::query(
            r"UPDATE loyalty_accounts SET
                points_balance = $2,
                lifetime_points = $3,
                tier = CASE
                    WHEN $3 >= 10000 THEN 'platinum'
                    WHEN $3 >= 5000 THEN 'gold'
                    WHEN $3 >= 1000 THEN 'silver'
                    ELSE 'bronze'
                END,
                updated_at = NOW()
              WHERE user_id = $1",
        )
        .bind(user_id)
        .bind(new_balance)
        .bind(new_lifetime)
        .execute(&mut *tx)
        .await?;

        // Insert transaction
        let tx_row = sqlx::query_as::<_, LoyaltyTxRow>(
            r"INSERT INTO loyalty_transactions (account_id, order_id, points, reason, balance_after, expires_at)
             VALUES ($1, $2, $3, 'order_complete', $4, $5)
             RETURNING *",
        )
        .bind(account.id)
        .bind(order_id)
        .bind(points)
        .bind(new_balance)
        .bind(expiry)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(tx_row)
    }

    /// Redeem points (deduct from balance).
    /// Returns the transaction row, or an error if insufficient balance.
    pub async fn redeem(
        &self,
        user_id: Uuid,
        points: i32,
        order_id: Option<Uuid>,
    ) -> Result<LoyaltyTxRow, sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        let account = sqlx::query_as::<_, LoyaltyAccountRow>(
            "SELECT * FROM loyalty_accounts WHERE user_id = $1 FOR UPDATE",
        )
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;

        // The overdraw guard is `ecom_core::loyalty::PointsLedger::redeem`
        // — the same decision the spec proves (Omni.Loyalty) and the same
        // one the property tests exercise. It used to be the bare
        // comparison below, duplicated from the spec with nothing able to
        // reach it; the row lock above is what makes calling a pure guard
        // sufficient under concurrency.
        // A negative column (corrupt data) or a negative request is mapped
        // to zero rather than reinterpreted: the old bare comparison let a
        // negative request *credit* points (`balance - (-n)`), and
        // `unsigned_abs` would have turned a corrupt balance into a huge
        // one. Both now fail closed.
        let balance = u64::try_from(account.points_balance).unwrap_or(0);
        let spend = u64::try_from(points).unwrap_or(0);
        let ledger = ecom_core::loyalty::PointsLedger::new(balance);
        let Some(accepted) = ledger.redeem(spend) else {
            tx.rollback().await?;
            return Err(sqlx::Error::Protocol(
                "Insufficient loyalty points for redemption".into(),
            ));
        };

        let new_balance = i32::try_from(accepted.balance()).unwrap_or(i32::MAX);

        sqlx::query("UPDATE loyalty_accounts SET points_balance = $2, updated_at = NOW() WHERE user_id = $1")
            .bind(user_id)
            .bind(new_balance)
            .execute(&mut *tx)
            .await?;

        let tx_row = sqlx::query_as::<_, LoyaltyTxRow>(
            r"INSERT INTO loyalty_transactions (account_id, order_id, points, reason, balance_after)
             VALUES ($1, $2, $3, 'redemption', $4)
             RETURNING *",
        )
        .bind(account.id)
        .bind(order_id)
        .bind(-points)
        .bind(new_balance)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(tx_row)
    }

    /// List transactions for an account (most recent first).
    pub async fn list_transactions(
        &self,
        user_id: Uuid,
        limit: i64,
    ) -> Result<Vec<LoyaltyTxRow>, sqlx::Error> {
        let account = sqlx::query_as::<_, LoyaltyAccountRow>(
            "SELECT * FROM loyalty_accounts WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(account) = account else {
            return Ok(Vec::new());
        };

        sqlx::query_as::<_, LoyaltyTxRow>(
            "SELECT * FROM loyalty_transactions WHERE account_id = $1 ORDER BY created_at DESC LIMIT $2",
        )
        .bind(account.id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Expire points that have passed their expiry date.
    /// Returns the number of transactions expired.
    ///
    /// `RESEARCH_LOOP` cycle 4, iteration 1. The award row's own `expires_at`
    /// is the per-award marker: processing clears it (NULL already means
    /// "no pending expiry" in this column's semantics), so the sweep is
    /// idempotent per award and an account's SECOND expiring award is no
    /// longer suppressed by its first. The previous dedupe — `NOT EXISTS
    /// (any expiry row for this account)` — meant expiry silently stopped
    /// for an account after its first expiry event, making every later
    /// award immortal.
    pub async fn expire_old_points(&self) -> Result<u64, sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        // Find expired transactions that haven't been expired yet. No
        // NOT EXISTS: the marker lives on the award row itself.
        let expired: Vec<(Uuid, Uuid, i32)> = sqlx::query_as(
            r"SELECT t.id, t.account_id, t.points FROM loyalty_transactions t
              WHERE t.expires_at IS NOT NULL
                AND t.expires_at < NOW()
                AND t.points > 0",
        )
        .fetch_all(&mut *tx)
        .await?;

        let mut count = 0u64;
        for (tx_id, account_id, points) in &expired {
            // Re-check under the account lock: a concurrent sweep may have
            // collected and processed this award between our SELECT and
            // here — both sweeps' candidates were read before either
            // committed, so exactly one of them must win this row.
            let still_pending: Option<(Option<chrono::DateTime<chrono::Utc>>,)> = sqlx::query_as(
                "SELECT expires_at FROM loyalty_transactions WHERE id = $1 FOR UPDATE",
            )
            .bind(tx_id)
            .fetch_optional(&mut *tx)
            .await?;
            match still_pending {
                Some((Some(_expires_at),)) => {}
                _ => continue,
            }

            // Get current balance
            let account: LoyaltyAccountRow =
                sqlx::query_as("SELECT * FROM loyalty_accounts WHERE id = $1 FOR UPDATE")
                    .bind(account_id)
                    .fetch_one(&mut *tx)
                    .await?;

            let deduction = (*points).min(account.points_balance);
            let new_balance = account.points_balance - deduction;

            sqlx::query(
                "UPDATE loyalty_accounts SET points_balance = $2, updated_at = NOW() WHERE id = $1",
            )
            .bind(account_id)
            .bind(new_balance)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                r"INSERT INTO loyalty_transactions (account_id, order_id, points, reason, balance_after)
                 VALUES ($1, NULL, $2, 'expiry', $3)",
            )
            .bind(account_id)
            .bind(-deduction)
            .bind(new_balance)
            .execute(&mut *tx)
            .await?;

            // Clear the marker so this award is never expired twice —
            // under the same transaction as the deduction, so a crash
            // rolls both back together.
            sqlx::query("UPDATE loyalty_transactions SET expires_at = NULL WHERE id = $1")
                .bind(tx_id)
                .execute(&mut *tx)
                .await?;

            count += 1;
        }

        tx.commit().await?;
        Ok(count)
    }
}

// ── Rewards catalog + vouchers (Wave F5) ───────────────────────────

/// A claimable reward from the catalog.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct RewardRow {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub description: String,
    pub points_cost: i32,
    pub kind: String,
    pub value_pence: i32,
}

/// An issued voucher (single-use, bound to one user).
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct VoucherRow {
    pub id: Uuid,
    pub code: String,
    pub kind: String,
    pub value_pence: i32,
    pub status: String,
    pub order_id: Option<Uuid>,
    pub expires_at: chrono::DateTime<Utc>,
    pub created_at: chrono::DateTime<Utc>,
}

impl LoyaltyRepo {
    /// Active rewards, cheapest first.
    ///
    /// # Errors
    ///
    /// Propagates sqlx errors.
    pub async fn list_rewards(&self) -> sqlx::Result<Vec<RewardRow>> {
        sqlx::query_as(
            r"SELECT id, code, name, description, points_cost, kind, value_pence
               FROM loyalty_rewards WHERE is_active = true ORDER BY sort ASC, points_cost ASC",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Tier earn multiplier (applied to order awards).
    #[must_use]
    pub fn tier_multiplier(tier: &str) -> f64 {
        match tier {
            "platinum" => 1.5,
            "gold" => 1.25,
            "silver" => 1.1,
            _ => 1.0,
        }
    }

    /// Claim a reward: deduct points and issue a voucher atomically.
    /// `Err(Protocol)` with a human message on insufficient balance or
    /// unknown reward.
    ///
    /// # Errors
    ///
    /// Propagates sqlx errors.
    pub async fn claim_reward(
        &self,
        user_id: Uuid,
        reward_id: Uuid,
    ) -> Result<VoucherRow, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let reward: Option<(String, String, i32, String, i32)> = sqlx::query_as(
            r"SELECT code, name, points_cost, kind, value_pence
               FROM loyalty_rewards WHERE id = $1 AND is_active = true",
        )
        .bind(reward_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((code, _name, points_cost, kind, value_pence)) = reward else {
            tx.rollback().await?;
            return Err(sqlx::Error::Protocol("Reward not found".into()));
        };

        let account = sqlx::query_as::<_, LoyaltyAccountRow>(
            "SELECT * FROM loyalty_accounts WHERE user_id = $1 FOR UPDATE",
        )
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("No loyalty account".into()))?;
        if account.points_balance < points_cost {
            tx.rollback().await?;
            return Err(sqlx::Error::Protocol(format!(
                "Insufficient points: need {points_cost}, have {}",
                account.points_balance
            )));
        }
        let new_balance = account.points_balance - points_cost;
        sqlx::query("UPDATE loyalty_accounts SET points_balance = $2, updated_at = now() WHERE user_id = $1")
            .bind(user_id)
            .bind(new_balance)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r"INSERT INTO loyalty_transactions (account_id, order_id, points, reason, balance_after)
              SELECT id, NULL, $2, 'reward_claim', $3 FROM loyalty_accounts WHERE user_id = $1",
        )
        .bind(user_id)
        .bind(-points_cost)
        .bind(new_balance)
        .execute(&mut *tx)
        .await?;

        let voucher_code = format!("HBV-{}", crate_code());
        let voucher = sqlx::query_as::<_, VoucherRow>(
            r"INSERT INTO loyalty_vouchers (code, user_id, reward_id, kind, value_pence)
              VALUES ($1, $2, $3, $4, $5)
              RETURNING id, code, kind, value_pence, status, order_id, expires_at, created_at",
        )
        .bind(&voucher_code)
        .bind(user_id)
        .bind(reward_id)
        .bind(&kind)
        .bind(value_pence)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        let _ = code;
        Ok(voucher)
    }

    /// The user's vouchers, active first.
    ///
    /// # Errors
    ///
    /// Propagates sqlx errors.
    pub async fn list_vouchers(&self, user_id: Uuid) -> sqlx::Result<Vec<VoucherRow>> {
        sqlx::query_as(
            r"SELECT id, code, kind, value_pence, status, order_id, expires_at, created_at
               FROM loyalty_vouchers WHERE user_id = $1
               ORDER BY status = 'active' DESC, created_at DESC LIMIT 30",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Find an active, unexpired voucher owned by the user (checkout
    /// validation).
    ///
    /// # Errors
    ///
    /// Propagates sqlx errors.
    pub async fn find_active_voucher(
        &self,
        user_id: Uuid,
        code: &str,
    ) -> sqlx::Result<Option<VoucherRow>> {
        sqlx::query_as(
            r"SELECT id, code, kind, value_pence, status, order_id, expires_at, created_at
               FROM loyalty_vouchers
              WHERE user_id = $1 AND code = $2 AND status = 'active' AND expires_at > now()",
        )
        .bind(user_id)
        .bind(code)
        .fetch_optional(&self.pool)
        .await
    }

    /// Consume a voucher at order creation (idempotent on code).
    ///
    /// # Errors
    ///
    /// Propagates sqlx errors.
    pub async fn consume_voucher(
        &self,
        user_id: Uuid,
        code: &str,
        order_id: Uuid,
    ) -> sqlx::Result<bool> {
        let result = sqlx::query(
            r"UPDATE loyalty_vouchers SET status = 'used', order_id = $3
              WHERE user_id = $1 AND code = $2 AND status = 'active'",
        )
        .bind(user_id)
        .bind(code)
        .bind(order_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}

fn crate_code() -> String {
    use rand::Rng;
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rng();
    (0..8)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect()
}

#[cfg(test)]
mod reward_tests {
    use super::LoyaltyRepo;

    #[test]
    fn tier_multipliers_climb() {
        assert!(LoyaltyRepo::tier_multiplier("bronze") < LoyaltyRepo::tier_multiplier("silver"));
        assert!(LoyaltyRepo::tier_multiplier("silver") < LoyaltyRepo::tier_multiplier("gold"));
        assert!(LoyaltyRepo::tier_multiplier("gold") < LoyaltyRepo::tier_multiplier("platinum"));
        assert!((LoyaltyRepo::tier_multiplier("unknown") - 1.0).abs() < f64::EPSILON);
    }
}
