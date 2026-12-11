//! Creator portal repository: applications, approvals, and referral-code
//! attribution for automatic store-credit commissions.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// A creator application / profile row.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CreatorProfileRow {
    pub user_id: Uuid,
    pub status: String,
    pub social_links: serde_json::Value,
    pub audience_size: Option<String>,
    pub niche: Option<String>,
    pub display_name: Option<String>,
    pub reviewed_by: Option<Uuid>,
    pub reviewed_at: Option<DateTime<Utc>>,
    pub review_note: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone)]
pub struct CreatorRepo {
    pool: PgPool,
}

impl CreatorRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Submit (or resubmit after rejection / overwrite while pending) a
    /// creator application. Returns the row, or `None` when the caller is
    /// already approved (route surfaces the conflict).
    pub async fn apply(
        &self,
        user_id: Uuid,
        social_links: &serde_json::Value,
        audience_size: Option<&str>,
        niche: Option<&str>,
        display_name: Option<&str>,
    ) -> Result<Option<CreatorProfileRow>, sqlx::Error> {
        let row = sqlx::query_as::<_, CreatorProfileRow>(
            r"INSERT INTO creator_profiles
                   (user_id, status, social_links, audience_size, niche, display_name)
               VALUES ($1, 'pending', $2, $3, $4, $5)
               ON CONFLICT (user_id) DO UPDATE SET
                   social_links = EXCLUDED.social_links,
                   audience_size = EXCLUDED.audience_size,
                   niche = EXCLUDED.niche,
                   display_name = EXCLUDED.display_name,
                   updated_at = now()
               WHERE creator_profiles.status IN ('pending', 'rejected')
               RETURNING *",
        )
        .bind(user_id)
        .bind(social_links)
        .bind(audience_size)
        .bind(niche)
        .bind(display_name)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Fetch a creator profile by user.
    pub async fn get(&self, user_id: Uuid) -> Result<Option<CreatorProfileRow>, sqlx::Error> {
        sqlx::query_as::<_, CreatorProfileRow>("SELECT * FROM creator_profiles WHERE user_id = $1")
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Approve a pending application.
    pub async fn approve(
        &self,
        user_id: Uuid,
        reviewed_by: Uuid,
        note: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            r"UPDATE creator_profiles
                  SET status = 'approved', reviewed_by = $2, reviewed_at = now(),
                      review_note = $3, updated_at = now()
                WHERE user_id = $1 AND status = 'pending'",
        )
        .bind(user_id)
        .bind(reviewed_by)
        .bind(note)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Reject a pending application (customer may re-apply later).
    pub async fn reject(
        &self,
        user_id: Uuid,
        reviewed_by: Uuid,
        note: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            r"UPDATE creator_profiles
                  SET status = 'rejected', reviewed_by = $2, reviewed_at = now(),
                      review_note = $3, updated_at = now()
                WHERE user_id = $1 AND status = 'pending'",
        )
        .bind(user_id)
        .bind(reviewed_by)
        .bind(note)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// List applications by status, newest first.
    pub async fn list_by_status(
        &self,
        status: &str,
        limit: i64,
    ) -> Result<Vec<CreatorProfileRow>, sqlx::Error> {
        sqlx::query_as::<_, CreatorProfileRow>(
            "SELECT * FROM creator_profiles WHERE status = $1 ORDER BY updated_at DESC LIMIT $2",
        )
        .bind(status)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Resolve the approved-creator user for an order's promo code.
    ///
    /// Attribution chain (email stored encrypted in the referral table, so
    /// the join happens in Rust): promo code → `customer_referral_codes`
    /// ciphertext → decrypt → `users` → approved `creator_profiles`.
    pub async fn find_creator_for_promo_code(
        &self,
        promo_code: &str,
        referral_encryption_key: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let ciphertext: Option<(Vec<u8>,)> = sqlx::query_as(
            r"SELECT email_ciphertext FROM customer_referral_codes
                WHERE code = UPPER($1) AND is_active = true",
        )
        .bind(promo_code.trim())
        .fetch_optional(&self.pool)
        .await?;
        let Some((ciphertext,)) = ciphertext else {
            return Ok(None);
        };
        // Malformed/undecryptable code rows must not break the pipeline.
        let Ok(referrer_email) =
            crate::referral::decrypt_ciphertext(&ciphertext, referral_encryption_key)
        else {
            return Ok(None);
        };
        let creator: Option<(Uuid,)> = sqlx::query_as(
            r"SELECT u.id FROM users u
                 JOIN creator_profiles cp ON cp.user_id = u.id AND cp.status = 'approved'
                WHERE u.email = $1",
        )
        .bind(referrer_email.to_lowercase())
        .fetch_optional(&self.pool)
        .await?;
        Ok(creator.map(|(id,)| id))
    }

    /// The credited amount for a referred order: `base × percent / 100`,
    /// rounded half-even at 2dp (`rust_decimal`'s default
    /// `MidpointNearestEven` — the spec: `Omni/Commission.lean`'s
    /// payout-direction rule, cycle 9). Pure and total; zero and
    /// negative results are refused upstream by the zero-refusal check.
    pub fn creator_earnings(base: Decimal, percent: Decimal) -> Decimal {
        (base * percent / Decimal::from(100)).round_dp(2)
    }

    /// Idempotent creator commission: `percent` of `base` credited to the
    /// creator's store-credit balance for a referred order. Exactly-once per
    /// (creator, order) via a transactional existence check; the account
    /// upsert + ledger insert share the transaction.
    #[allow(clippy::significant_drop_tightening)]
    pub async fn issue_commission(
        &self,
        creator_user_id: Uuid,
        order_id: Uuid,
        base: Decimal,
        percent: Decimal,
    ) -> Result<Decimal, sqlx::Error> {
        let amount = Self::creator_earnings(base, percent);
        if amount <= Decimal::ZERO {
            return Ok(Decimal::ZERO);
        }
        let mut tx = self.pool.begin().await?;

        // Serialize the check-then-act idempotency per (creator, order):
        // two concurrent issuances (both confirmation rails firing for the
        // same order) must not both pass the existence check. Transaction-
        // scoped, auto-released at commit/rollback; mirrors the hardened
        // refund admission (refund_repo.rs).
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('creator_commission:' || $1::text || ':' || $2::text, 0))")
            .bind(creator_user_id)
            .bind(order_id)
            .execute(&mut *tx)
            .await?;

        let already: Option<(Decimal,)> = sqlx::query_as(
            r"SELECT amount FROM store_credit_transactions
                WHERE user_id = $1 AND order_id = $2 AND reason = 'creator_earning'",
        )
        .bind(creator_user_id)
        .bind(order_id)
        .fetch_optional(&mut *tx)
        .await?;
        if already.is_some() {
            tx.commit().await?;
            return Ok(Decimal::ZERO); // already commissioned
        }

        let (new_balance,): (Decimal,) = sqlx::query_as(
            r"INSERT INTO store_credit_accounts (user_id, balance)
               VALUES ($1, $2)
               ON CONFLICT (user_id) DO UPDATE
                 SET balance = store_credit_accounts.balance + $2, updated_at = now()
               RETURNING balance",
        )
        .bind(creator_user_id)
        .bind(amount)
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query(
            r"INSERT INTO store_credit_transactions
                   (user_id, amount, balance_after, reason, order_id, note)
               VALUES ($1, $2, $3, 'creator_earning', $4, $5)",
        )
        .bind(creator_user_id)
        .bind(amount)
        .bind(new_balance)
        .bind(order_id)
        .bind("Creator commission for referred order")
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(amount)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn commission_math_rounds_to_2dp() {
        // 10% of odd subtotals must round to pence, never negative/NaN.
        // NOTE: round_dp uses banker's rounding (midpoint-nearest-even),
        // matching the FX display_total convention used elsewhere.
        let cases = [
            ("54.00", "5.40"),
            ("7.99", "0.80"), // 0.799 → 0.80
            ("0.15", "0.02"), // 0.015 → 0.02 (even at 2nd dp)
            ("0.05", "0.00"), // 0.005 → 0.00 (banker's, toward even)
        ];
        for (base, expect) in cases {
            let b = Decimal::from_str(base).unwrap();
            let pct = Decimal::from(10);
            let amount = (b * pct / Decimal::from(100)).round_dp(2);
            assert_eq!(amount, Decimal::from_str(expect).unwrap(), "base {base}");
        }
    }

    #[test]
    fn commission_never_negative() {
        let b = Decimal::from_str("0").unwrap();
        let amount = (b * Decimal::from(10) / Decimal::from(100)).round_dp(2);
        assert!(amount >= Decimal::ZERO);
    }
}

#[cfg(test)]
mod creator_earnings_tests {
    //! Property mirrors of `Omni/CreatorEarnings.lean` + the payout
    //! contract (`RESEARCH_LOOP` cycle 9, main-checkout): half-even
    //! rounding at 2dp, never negative, never above the exact split
    //! rounded up, monotone in base and rate.

    use super::CreatorRepo;
    use rust_decimal::Decimal;

    fn d(s: &str) -> Decimal {
        s.parse().expect("valid decimal literal")
    }

    #[test]
    fn exact_split_when_divisible() {
        // 10.00 × 10.00% = 1.00 — no rounding needed.
        assert_eq!(
            CreatorRepo::creator_earnings(d("10.00"), d("10.00")),
            d("1.00")
        );
    }

    #[test]
    fn half_even_ties_to_even() {
        // 10.00 × 3.35% = 0.335 → exactly half → ties to even → 0.34.
        assert_eq!(
            CreatorRepo::creator_earnings(d("10.00"), d("3.35")),
            d("0.34")
        );
    }

    #[test]
    fn half_even_ties_down_to_even_at_half() {
        // 10.00 × 3.25% = 0.325 → exactly half → ties to even → 0.32.
        assert_eq!(
            CreatorRepo::creator_earnings(d("10.00"), d("3.25")),
            d("0.32")
        );
    }

    #[test]
    fn zero_base_and_zero_rate_credit_nothing() {
        assert_eq!(
            CreatorRepo::creator_earnings(Decimal::ZERO, d("10.00")),
            Decimal::ZERO
        );
        assert_eq!(
            CreatorRepo::creator_earnings(d("10.00"), Decimal::ZERO),
            Decimal::ZERO
        );
    }

    #[test]
    fn monotone_in_base_and_rate() {
        let low = CreatorRepo::creator_earnings(d("10.00"), d("5.00"));
        let high = CreatorRepo::creator_earnings(d("20.00"), d("5.00"));
        assert!(low <= high);
        let low = CreatorRepo::creator_earnings(d("10.00"), d("5.00"));
        let high = CreatorRepo::creator_earnings(d("10.00"), d("7.50"));
        assert!(low <= high);
    }
}
