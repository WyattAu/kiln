//! FSMS-05 exception log repository.
//!
//! Immutable food-safety evidence rows: door faults, hold-temperature
//! excursions, allocation blocks. Shared by the HTTP door-open path
//! (customer-facing, best-effort writes) and the worker temp monitor
//! (background, authoritative).

use sqlx::PgPool;

/// Exception kinds (mirrors the `fsms_exceptions.kind` CHECK).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsmsKind {
    DoorFault,
    TempExcursion,
    AllocationBlocked,
    Other,
}

impl FsmsKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DoorFault => "door_fault",
            Self::TempExcursion => "temp_excursion",
            Self::AllocationBlocked => "allocation_blocked",
            Self::Other => "other",
        }
    }
}

/// Exception details for [`record`].
#[derive(Debug, Clone, Default)]
pub struct FsmsEvent {
    pub locker_site_id: Option<uuid::Uuid>,
    pub door_label: Option<String>,
    pub zone: Option<String>,
    pub observed_celsius: Option<rust_decimal::Decimal>,
    pub detail: String,
    pub order_id: Option<uuid::Uuid>,
}

/// Record an exception. Returns the row count written (0 = the insert
/// failed — callers decide whether that is fatal for their context).
pub async fn record(pool: &PgPool, kind: FsmsKind, ev: FsmsEvent) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "INSERT INTO fsms_exceptions
             (kind, locker_site_id, door_label, zone, observed_celsius, detail, order_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(kind.as_str())
    .bind(ev.locker_site_id)
    .bind(ev.door_label)
    .bind(ev.zone)
    .bind(ev.observed_celsius)
    .bind(ev.detail)
    .bind(ev.order_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

/// Recent exceptions for the compliance dashboard.
///
/// # Errors
///
/// Propagates sqlx errors.
pub async fn list_recent(
    pool: &PgPool,
    limit: i64,
) -> sqlx::Result<
    Vec<(
        uuid::Uuid,
        String,
        Option<String>,
        Option<String>,
        Option<rust_decimal::Decimal>,
        String,
        chrono::DateTime<chrono::Utc>,
    )>,
> {
    sqlx::query_as(
        "SELECT id, kind, door_label, zone, observed_celsius, detail, created_at
         FROM fsms_exceptions ORDER BY created_at DESC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_map_to_wire_strings() {
        assert_eq!(FsmsKind::DoorFault.as_str(), "door_fault");
        assert_eq!(FsmsKind::TempExcursion.as_str(), "temp_excursion");
        assert_eq!(FsmsKind::AllocationBlocked.as_str(), "allocation_blocked");
        assert_eq!(FsmsKind::Other.as_str(), "other");
    }
}
