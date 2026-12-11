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
    pub vendor_id: Option<uuid::Uuid>,
    pub door_label: Option<String>,
    pub zone: Option<String>,
    pub observed_celsius: Option<rust_decimal::Decimal>,
    pub detail: String,
    pub order_id: Option<uuid::Uuid>,
    /// Who signed the attestation (defaults to `"system"`).
    pub recorded_by: Option<String>,
}

/// Routine log kinds (mirrors the `fsms_logs.kind` CHECK): operational
/// attestations, as opposed to fault evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutineKind {
    Handover,
    Transport,
    ProbeTemp,
    Cleaning,
    Complaint,
}

impl RoutineKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Handover => "handover",
            Self::Transport => "transport",
            Self::ProbeTemp => "probe_temp",
            Self::Cleaning => "cleaning",
            Self::Complaint => "complaint",
        }
    }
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

/// Record a routine operational attestation (handover, transport,
/// probe temp, cleaning, complaint). Append-only like the exceptions
/// table — corrections are new rows, never edits.
///
/// # Errors
///
/// Propagates sqlx errors.
pub async fn record_routine(pool: &PgPool, kind: RoutineKind, ev: FsmsEvent) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "INSERT INTO fsms_logs
             (kind, locker_site_id, vendor_id, order_id, door_label, zone,
              observed_celsius, detail, recorded_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(kind.as_str())
    .bind(ev.locker_site_id)
    .bind(ev.vendor_id)
    .bind(ev.order_id)
    .bind(ev.door_label)
    .bind(ev.zone)
    .bind(ev.observed_celsius)
    .bind(ev.detail)
    .bind(ev.recorded_by.unwrap_or_else(|| "system".to_string()))
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

/// Recent routine logs, newest first, optionally filtered by kind.
///
/// # Errors
///
/// Propagates sqlx errors.
pub async fn list_routine(
    pool: &PgPool,
    kind: Option<&str>,
    limit: i64,
    offset: i64,
) -> sqlx::Result<
    Vec<(
        uuid::Uuid,
        String,
        Option<uuid::Uuid>,
        Option<String>,
        Option<rust_decimal::Decimal>,
        String,
        String,
        chrono::DateTime<chrono::Utc>,
    )>,
> {
    sqlx::query_as(
        "SELECT id, kind, vendor_id, zone, observed_celsius, detail, recorded_by, created_at
         FROM fsms_logs
         WHERE ($1::text IS NULL OR kind = $1)
         ORDER BY created_at DESC LIMIT $2 OFFSET $3",
    )
    .bind(kind)
    .bind(limit)
    .bind(offset)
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
        assert_eq!(RoutineKind::Handover.as_str(), "handover");
        assert_eq!(RoutineKind::Transport.as_str(), "transport");
        assert_eq!(RoutineKind::ProbeTemp.as_str(), "probe_temp");
        assert_eq!(RoutineKind::Cleaning.as_str(), "cleaning");
        assert_eq!(RoutineKind::Complaint.as_str(), "complaint");
    }
}
