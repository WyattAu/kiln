//! Gated device-plane schema (food-ops binaries only).
//!
//! Durable counterparts of the in-memory [`crate::commands`] semantics:
//! `device_commands` rows are delivered with `delivered_at` stamped and
//! reclaimed by the same visibility-timeout sweep; `device_telemetry`
//! is an append-only series. Idempotent DDL, matching the engine's
//! patch convention; commerce brands never invoke this.

use sqlx::postgres::PgPool;
use uuid::Uuid;

use crate::commands::CommandStatus;

/// Apply the device-plane DDL. Returns failed-statement count
/// (0 = clean); callers log, not crash.
///
/// # Errors
///
/// Returns hard connection failures as `Err`.
pub async fn apply_device_schema(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS devices (
            id          UUID PRIMARY KEY,
            name        TEXT NOT NULL,
            venue_id    UUID,
            secret_hash TEXT NOT NULL,
            status      TEXT NOT NULL DEFAULT 'active',
            last_seen   TIMESTAMPTZ,
            created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE TABLE IF NOT EXISTS device_commands (
            command_id   UUID PRIMARY KEY,
            device_id    UUID NOT NULL REFERENCES devices (id),
            kind         TEXT NOT NULL,
            payload      JSONB NOT NULL DEFAULT 'null'::jsonb,
            status       TEXT NOT NULL DEFAULT 'pending',
            created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
            delivered_at TIMESTAMPTZ,
            acked_at     TIMESTAMPTZ
        )",
        "CREATE INDEX IF NOT EXISTS idx_device_commands_pending
            ON device_commands (device_id, created_at)
            WHERE status = 'pending'",
        "CREATE TABLE IF NOT EXISTS device_telemetry (
            device_id UUID NOT NULL REFERENCES devices (id),
            ts        TIMESTAMPTZ NOT NULL,
            frame     JSONB NOT NULL,
            PRIMARY KEY (device_id, ts)
        )",
    ];

    let mut failures = 0usize;
    for ddl in statements {
        if let Err(error) = sqlx::query(ddl).execute(pool).await {
            tracing::warn!(%error, "device schema statement failed");
            failures += 1;
        }
    }
    Ok(failures)
}

/// Enqueue a command durably (idempotent by command id).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn enqueue_command(
    pool: &PgPool,
    command_id: Uuid,
    device_id: Uuid,
    kind: &str,
    payload: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO device_commands (command_id, device_id, kind, payload)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (command_id) DO NOTHING",
    )
    .bind(command_id)
    .bind(device_id)
    .bind(kind)
    .bind(payload)
    .execute(pool)
    .await?;
    Ok(())
}

/// Deliver the next pending command for a device (claims it).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn next_pending_command(
    pool: &PgPool,
    device_id: Uuid,
) -> Result<Option<(Uuid, String, serde_json::Value)>, sqlx::Error> {
    let row: Option<(Uuid, String, serde_json::Value)> = sqlx::query_as(
        "UPDATE device_commands
            SET status = 'delivered', delivered_at = now()
          WHERE command_id = (
                SELECT command_id FROM device_commands
                 WHERE device_id = $1 AND status = 'pending'
                 ORDER BY created_at ASC
                 LIMIT 1
                 FOR UPDATE SKIP LOCKED
          )
         RETURNING command_id, kind, payload",
    )
    .bind(device_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Ack or fail a delivered command.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn settle_command(
    pool: &PgPool,
    command_id: Uuid,
    status: CommandStatus,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE device_commands
            SET status = $2,
                acked_at = CASE WHEN $2 IN ('acked', 'failed') THEN now() ELSE NULL END
          WHERE command_id = $1 AND status = 'delivered'",
    )
    .bind(command_id)
    .bind(status.as_str())
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Visibility-timeout reclaim for devices that died mid-command.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn reclaim_unacked(pool: &PgPool, timeout_secs: i64) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE device_commands
            SET status = 'pending', delivered_at = NULL
          WHERE status = 'delivered'
            AND delivered_at < now() - make_interval(secs => $1)",
    )
    .bind(timeout_secs)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}
