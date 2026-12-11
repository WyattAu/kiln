//! Group-order session repository (Wave F1).
//!
//! Shared baskets: a host opens a session at one vendor, participants
//! join by code and add their own lines, the host places ONE combined
//! order. Totals live on participants (`added_total`) and must
//! reconcile with the placed order's total.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

/// A group-order session row.
#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct GroupSessionRow {
    pub id: Uuid,
    pub vendor_id: Uuid,
    pub code: String,
    pub status: String,
    pub host_email: String,
    pub host_name: String,
    #[sqlx(default)]
    #[serde(skip_serializing)]
    pub host_token: Uuid,
    pub fulfilment_method: String,
    pub locker_site_id: Option<Uuid>,
    pub placed_order_id: Option<Uuid>,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

/// A participant row (`token` is the bearer for item adds; never
/// serialized to other participants).
#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct GroupParticipantRow {
    pub id: Uuid,
    pub session_id: Uuid,
    pub display_name: String,
    #[sqlx(default)]
    #[serde(skip_serializing)]
    pub token: Uuid,
    pub added_total: Decimal,
    pub payment_status: String,
    pub payment_method: String,
    pub stripe_payment_intent_id: Option<String>,
    pub joined_at: DateTime<Utc>,
}

/// One line in the shared basket (unit price includes extras/modifier
/// deltas, frozen at add time — same snapshot rule as `order_items`).
#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct GroupItemRow {
    pub id: Uuid,
    pub session_id: Uuid,
    pub participant_id: Uuid,
    pub product_variant_id: Uuid,
    pub product_name: String,
    pub variant_name: String,
    pub price: Decimal,
    pub quantity: i32,
    pub notes: Option<String>,
    pub extras: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

/// Repo for group-order sessions, participants, and items.
#[derive(Clone)]
pub struct GroupOrderRepo {
    pool: PgPool,
}

impl GroupOrderRepo {
    /// Create a new repo.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create a session with a generated join code. Returns the row.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn create_session(
        &self,
        vendor_id: Uuid,
        host_email: &str,
        host_name: &str,
        fulfilment_method: &str,
        locker_site_id: Option<Uuid>,
        expires_at: DateTime<Utc>,
    ) -> Result<GroupSessionRow, sqlx::Error> {
        // Retry on the (astronomically unlikely) code collision.
        for _ in 0..5 {
            let code = generate_code();
            let row = sqlx::query_as::<_, GroupSessionRow>(
                r"INSERT INTO group_order_sessions
                    (vendor_id, code, host_email, host_name, fulfilment_method, locker_site_id, expires_at)
                  VALUES ($1, $2, $3, $4, $5, $6, $7)
                  RETURNING id, vendor_id, code, status, host_email, host_name, host_token,
                            fulfilment_method, locker_site_id, placed_order_id, expires_at, created_at",
            )
            .bind(vendor_id)
            .bind(&code)
            .bind(host_email)
            .bind(host_name)
            .bind(fulfilment_method)
            .bind(locker_site_id)
            .bind(expires_at)
            .fetch_one(&self.pool)
            .await;
            match row {
                Ok(session) => return Ok(session),
                Err(sqlx::Error::Database(db)) if db.is_unique_violation() => {}
                Err(e) => return Err(e),
            }
        }
        Err(sqlx::Error::ColumnNotFound(
            "group order code collision after 5 attempts".into(),
        ))
    }

    /// Look up an open session by join code. Expired/placed/cancelled
    /// sessions read as their true status (callers decide visibility).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn by_code(&self, code: &str) -> Result<Option<GroupSessionRow>, sqlx::Error> {
        sqlx::query_as::<_, GroupSessionRow>(
            r"SELECT id, vendor_id, code, status, host_email, host_name, host_token,
                     fulfilment_method, locker_site_id, placed_order_id, expires_at, created_at
               FROM group_order_sessions WHERE code = $1",
        )
        .bind(code)
        .fetch_optional(&self.pool)
        .await
    }

    /// Look up a session by id.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn get(&self, id: Uuid) -> Result<Option<GroupSessionRow>, sqlx::Error> {
        sqlx::query_as::<_, GroupSessionRow>(
            r"SELECT id, vendor_id, code, status, host_email, host_name, host_token,
                     fulfilment_method, locker_site_id, placed_order_id, expires_at, created_at
               FROM group_order_sessions WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Expire stale open sessions (lazy + sweeper path). Returns the
    /// number expired.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn expire_stale(&self) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE group_order_sessions SET status = 'expired', updated_at = now()
              WHERE status IN ('open', 'ordering') AND expires_at < now()",
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Join a session (unique `display_name` per session).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error` (unique violation = name taken).
    pub async fn join(
        &self,
        session_id: Uuid,
        display_name: &str,
    ) -> Result<GroupParticipantRow, sqlx::Error> {
        sqlx::query_as::<_, GroupParticipantRow>(
            r"INSERT INTO group_order_participants (session_id, display_name)
              VALUES ($1, $2)
              RETURNING id, session_id, display_name, token, added_total,
                        payment_status, payment_method, stripe_payment_intent_id, joined_at",
        )
        .bind(session_id)
        .bind(display_name)
        .fetch_one(&self.pool)
        .await
    }

    /// Find a participant by bearer token.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn participant_by_token(
        &self,
        token: Uuid,
    ) -> Result<Option<GroupParticipantRow>, sqlx::Error> {
        sqlx::query_as::<_, GroupParticipantRow>(
            r"SELECT id, session_id, display_name, token, added_total,
                     payment_status, payment_method, stripe_payment_intent_id, joined_at
               FROM group_order_participants WHERE token = $1",
        )
        .bind(token)
        .fetch_optional(&self.pool)
        .await
    }

    /// List a session's participants.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn participants(
        &self,
        session_id: Uuid,
    ) -> Result<Vec<GroupParticipantRow>, sqlx::Error> {
        sqlx::query_as::<_, GroupParticipantRow>(
            r"SELECT id, session_id, display_name, token, added_total,
                     payment_status, payment_method, stripe_payment_intent_id, joined_at
               FROM group_order_participants WHERE session_id = $1 ORDER BY joined_at ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Add an item line and refresh the participant's `added_total`
    /// in one transaction.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    #[allow(clippy::too_many_arguments)]
    pub async fn add_item(
        &self,
        session_id: Uuid,
        participant_id: Uuid,
        variant_id: Uuid,
        product_name: &str,
        variant_name: &str,
        unit_price: Decimal,
        quantity: i32,
        notes: Option<&str>,
        extras_snapshot: serde_json::Value,
    ) -> Result<GroupItemRow, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query_as::<_, GroupItemRow>(
            r"INSERT INTO group_order_items
                (session_id, participant_id, product_variant_id, product_name,
                 variant_name, price, quantity, notes, extras)
              VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
              RETURNING id, session_id, participant_id, product_variant_id,
                        product_name, variant_name, price, quantity, notes, extras, created_at",
        )
        .bind(session_id)
        .bind(participant_id)
        .bind(variant_id)
        .bind(product_name)
        .bind(variant_name)
        .bind(unit_price)
        .bind(quantity)
        .bind(notes)
        .bind(extras_snapshot)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            r"UPDATE group_order_participants
              SET added_total = added_total + $2 * $3
              WHERE id = $1",
        )
        .bind(participant_id)
        .bind(unit_price)
        .bind(quantity)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row)
    }

    /// List a session's items.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn items(&self, session_id: Uuid) -> Result<Vec<GroupItemRow>, sqlx::Error> {
        sqlx::query_as::<_, GroupItemRow>(
            r"SELECT id, session_id, participant_id, product_variant_id,
                     product_name, variant_name, price, quantity, notes, extras, created_at
               FROM group_order_items WHERE session_id = $1 ORDER BY created_at ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Mark a participant's payment settled.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn mark_paid(
        &self,
        participant_id: Uuid,
        payment_method: &str,
        stripe_pi: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"UPDATE group_order_participants
              SET payment_status = 'paid', payment_method = $2, stripe_payment_intent_id = $3
              WHERE id = $1",
        )
        .bind(participant_id)
        .bind(payment_method)
        .bind(stripe_pi)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Transition the session to `placed`, recording the order.
    /// Guarded: only `open`/`ordering` sessions can be placed.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn mark_placed(&self, session_id: Uuid, order_id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE group_order_sessions
              SET status = 'placed', placed_order_id = $2, updated_at = now()
              WHERE id = $1 AND status IN ('open', 'ordering')",
        )
        .bind(session_id)
        .bind(order_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Transition the session to `cancelled`/`expired` by the host.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn close(&self, session_id: Uuid, status: &str) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE group_order_sessions SET status = $2, updated_at = now()
              WHERE id = $1 AND status IN ('open', 'ordering')",
        )
        .bind(session_id)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}

/// Generate a 6-character join code — unambiguous alphabet, no
/// vowel-adjacent profanity risk (no vowels at all).
#[must_use]
pub fn generate_code() -> String {
    use rand::Rng;
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rng();
    (0..6)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::generate_code;

    #[test]
    fn codes_are_six_unambiguous_chars() {
        for _ in 0..200 {
            let code = generate_code();
            assert_eq!(code.len(), 6);
            assert!(
                code.chars()
                    .all(|c| "ABCDEFGHJKLMNPQRSTUVWXYZ23456789".contains(c)),
                "code {code} contains ambiguous chars"
            );
        }
    }
}
