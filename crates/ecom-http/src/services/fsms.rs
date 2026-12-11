//! FSMS-05 exception logging (HTTP-side facade).
//!
//! Thin delegation to `ecom_db::repositories::fsms_repo` so the door-open
//! route and the worker temp monitor share one implementation. Best-
//! effort here: customer-facing paths must never fail on evidence
//! writes (the repo returns counts; this facade logs failures).
use sqlx::PgPool;

pub use ecom_db::repositories::fsms_repo::{FsmsKind, list_recent};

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
    let observed = ev
        .observed_celsius
        .and_then(|c| rust_decimal::Decimal::try_from(c).ok());
    let event = ecom_db::repositories::fsms_repo::FsmsEvent {
        locker_site_id: ev.locker_site_id,
        door_label: ev.door_label.map(str::to_string),
        zone: ev.zone.map(str::to_string),
        observed_celsius: observed,
        detail: ev.detail.to_string(),
        order_id: ev.order_id,
        vendor_id: None,
        recorded_by: None,
    };
    let result = ecom_db::repositories::fsms_repo::record(pool, kind, event).await;
    if let Err(e) = result {
        tracing::warn!(error = %e, kind = kind.as_str(), "FSMS exception log write failed");
    }
}
