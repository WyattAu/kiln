//! FSMS-05 exception log (food-safety management system evidence).
//!
//! Every food-safety-relevant exception — locker door faults, hold
//! temperature excursions, allocation blocks — is recorded as an
//! immutable row. This is the operator-facing evidence pack the EHO
//! expects (docs FSMS-05) and the feed for the compliance dashboard.
//!
//! Writes are best-effort: a logging failure must never break the
//! customer-facing path (the exception is still visible in tracing).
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
pub struct FsmsEvent<'a> {
    pub locker_site_id: Option<uuid::Uuid>,
    pub door_label: Option<&'a str>,
    pub zone: Option<&'a str>,
    pub observed_celsius: Option<f64>,
    pub detail: &'a str,
    pub order_id: Option<uuid::Uuid>,
}

/// Record an exception. Best-effort: errors are logged, never returned
/// (call sites are customer-facing paths).
pub async fn record(pool: &PgPool, kind: FsmsKind, ev: FsmsEvent<'_>) {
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
    .await;
    if let Err(e) = result {
        tracing::warn!(error = %e, kind = kind.as_str(), "FSMS exception log write failed");
    }
}

/// Read the most recent exceptions (admin compliance dashboard).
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
        Option<f64>,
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
