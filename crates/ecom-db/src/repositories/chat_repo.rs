//! Per-order chat repository (see `docs/CHAT_DESIGN.md`).
use sqlx::PgPool;

/// One chat message as served to either party.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct ChatMessageRow {
    pub id: uuid::Uuid,
    pub sender_role: String,
    /// Customer messages carry the order token role — no user id leak.
    pub sender_name: Option<String>,
    pub body: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// List visible messages for an order, oldest first.
///
/// # Errors
///
/// Propagates sqlx errors.
pub async fn list_for_order(
    pool: &PgPool,
    order_id: uuid::Uuid,
    limit: i64,
) -> sqlx::Result<Vec<ChatMessageRow>> {
    sqlx::query_as(
        r"SELECT id, sender_role,
                  CASE WHEN sender_role = 'customer' THEN NULL ELSE sender_user_id::text END
                      AS sender_name,
                  body, created_at
             FROM order_chat_messages
            WHERE order_id = $1 AND hidden = false
            ORDER BY created_at ASC LIMIT $2",
    )
    .bind(order_id)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Insert a customer message (token-authenticated side). The sender
/// name is derived from the order itself, not user input.
///
/// # Errors
///
/// Propagates sqlx errors.
pub async fn insert_customer(
    pool: &PgPool,
    order_id: uuid::Uuid,
    body: &str,
) -> sqlx::Result<uuid::Uuid> {
    sqlx::query_scalar(
        r"INSERT INTO order_chat_messages (order_id, sender_role, body)
          VALUES ($1, 'customer', $2) RETURNING id",
    )
    .bind(order_id)
    .bind(body)
    .fetch_one(pool)
    .await
}

/// Insert a staff (vendor/admin) message.
///
/// # Errors
///
/// Propagates sqlx errors.
pub async fn insert_staff(
    pool: &PgPool,
    order_id: uuid::Uuid,
    sender_user_id: Option<uuid::Uuid>,
    body: &str,
) -> sqlx::Result<uuid::Uuid> {
    sqlx::query_scalar(
        r"INSERT INTO order_chat_messages (order_id, sender_role, sender_user_id, body)
          VALUES ($1, 'vendor', $2, $3) RETURNING id",
    )
    .bind(order_id)
    .bind(sender_user_id)
    .bind(body)
    .fetch_one(pool)
    .await
}

/// Soft-hide a message (moderation). Returns false when missing.
pub async fn hide(pool: &PgPool, message_id: uuid::Uuid) -> sqlx::Result<bool> {
    let result = sqlx::query("UPDATE order_chat_messages SET hidden = true WHERE id = $1")
        .bind(message_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Mark staff as having read the thread now (drives unread counts).
///
/// # Errors
///
/// Propagates sqlx errors.
pub async fn mark_staff_read(pool: &PgPool, order_id: uuid::Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE orders SET chat_staff_read_at = now() WHERE id = $1")
        .bind(order_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Unread customer-message counts per order for a set of orders.
/// Returns only orders with at least one unread message.
///
/// # Errors
///
/// Propagates sqlx errors.
pub async fn unread_counts(pool: &PgPool) -> sqlx::Result<Vec<(uuid::Uuid, i64)>> {
    sqlx::query_as(
        r"SELECT m.order_id, COUNT(*)::bigint
             FROM order_chat_messages m
             JOIN orders o ON o.id = m.order_id
            WHERE m.sender_role = 'customer'
              AND m.hidden = false
              AND o.status IN ('paid', 'processing', 'ready_for_collection', 'pending_payment')
              AND (o.chat_staff_read_at IS NULL OR m.created_at > o.chat_staff_read_at)
            GROUP BY m.order_id",
    )
    .fetch_all(pool)
    .await
}
