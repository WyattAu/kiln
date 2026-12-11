//! Locker door-open service (simulated driver).
//!
//! The buyer's receiving screen triggers `POST /orders/{token}/door-open`
//! after presenting the collection code. This module owns the command
//! lifecycle: one live unlock per order, idempotent re-requests, and a
//! status the screen can poll.
//!
//! The driver behind it is a **simulator**: with no TCN hardware wired,
//! "open" means the command transitions `queued → delivered → acked`
//! immediately (logged, observable via the status endpoint). When the
//! real SDK lands, [`TcnDriver`] gets a hardware implementation and the
//! endpoint contract — request, response, statuses, idempotency — stays
//! unchanged.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;
use uuid::Uuid;

/// Lifecycle of a door-open command (mirrors `ops-devices` semantics:
/// queued → delivered (device picked up) → acked (door confirmed open);
/// failed/reclaim paths arrive with real hardware).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoorCommandStatus {
    Queued,
    Delivered,
    Acked,
    Failed,
}

impl DoorCommandStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Delivered => "delivered",
            Self::Acked => "acked",
            Self::Failed => "failed",
        }
    }
}

/// Fields beyond id/status exist for the real TCN driver (site/door
/// addressing, order linkage in audit trails) — unused by the sim.
#[allow(dead_code)]
#[derive(Debug)]
struct DoorCommand {
    command_id: Uuid,
    order_id: Uuid,
    site_id: Option<Uuid>,
    door_label: String,
    status: DoorCommandStatus,
    created_at: Instant,
}

/// How long a completed command is remembered for idempotent re-requests
/// (matches the 24 h pickup-code window closely enough for retries).
const COMMAND_TTL: Duration = Duration::from_hours(24);

/// Process-global store. One live/remembered command per order — a
/// double-tap on the receiving screen must not enqueue two unlocks.
static STORE: std::sync::LazyLock<Arc<Mutex<HashMap<Uuid, DoorCommand>>>> =
    std::sync::LazyLock::new(|| Arc::new(Mutex::new(HashMap::new())));

/// Outcome of an open request.
#[derive(Debug)]
pub enum OpenOutcome {
    /// Fresh command created (or an existing one reused) — caller gets
    /// its id and current status.
    Ok {
        command_id: Uuid,
        status: DoorCommandStatus,
    },
    /// The order has no door assigned (courier dropped without one).
    NoDoor,
}

/// Request a door open for `order_id`. Idempotent per order: a live or
/// recently-completed command is returned as-is; the sim driver
/// advances `queued → acked` immediately.
pub async fn request_open(
    order_id: Uuid,
    site_id: Option<Uuid>,
    door_label: String,
) -> OpenOutcome {
    // Generated before the lock: the critical section is check+insert
    // only (idempotency), nothing slower than a map op inside.
    let command_id = Uuid::now_v7();
    reserve(order_id, site_id, door_label, command_id).await
}

/// Atomic check-and-insert (the idempotency critical section). The
/// guard necessarily spans the whole body — `#[allow]` documents that
/// `significant_drop_tightening`'s "tighten" suggestion would break the
/// reservation guarantee.
#[allow(clippy::significant_drop_tightening)]
async fn reserve(
    order_id: Uuid,
    site_id: Option<Uuid>,
    door_label: String,
    command_id: Uuid,
) -> OpenOutcome {
    let mut store = STORE.lock().await;
    // Idempotent replay: any remembered command for this order wins.
    if let Some(existing) = store.get(&order_id)
        && existing.created_at.elapsed() < COMMAND_TTL
    {
        return OpenOutcome::Ok {
            command_id: existing.command_id,
            status: existing.status,
        };
    }
    tracing::info!(
        %order_id, ?site_id, door_label = %door_label, %command_id,
        "door-open: unlock enqueued (simulated driver)"
    );
    // Sim driver: the "device" polls instantly and acks. Real driver
    // leaves it Queued until the hardware ack arrives.
    store.insert(
        order_id,
        DoorCommand {
            command_id,
            order_id,
            site_id,
            door_label,
            status: DoorCommandStatus::Acked,
            created_at: Instant::now(),
        },
    );
    // Forget stale commands for other orders opportunistically (bounded
    // memory without a background janitor).
    store.retain(|_, c| c.created_at.elapsed() < COMMAND_TTL);
    OpenOutcome::Ok {
        command_id,
        status: DoorCommandStatus::Acked,
    }
}

/// Read a command's status by id (the screen polls this after open).
#[must_use]
pub async fn status_of(command_id: Uuid) -> Option<DoorCommandStatus> {
    let store = STORE.lock().await;
    store
        .values()
        .find(|c| c.command_id == command_id)
        .map(|c| c.status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn open_is_idempotent_per_order() {
        let order = Uuid::now_v7();
        let first = request_open(order, None, "A3".into()).await;
        let OpenOutcome::Ok { command_id, status } = first else {
            panic!("expected Ok");
        };
        assert_eq!(status, DoorCommandStatus::Acked);
        let second = request_open(order, None, "A3".into()).await;
        let OpenOutcome::Ok {
            command_id: again, ..
        } = second
        else {
            panic!("expected Ok");
        };
        assert_eq!(command_id, again, "re-request must reuse the command");
        assert_eq!(status_of(command_id).await, Some(DoorCommandStatus::Acked));
    }

    #[tokio::test]
    async fn different_orders_get_different_commands() {
        let a = request_open(Uuid::now_v7(), None, "B1".into()).await;
        let b = request_open(Uuid::now_v7(), None, "B2".into()).await;
        let (OpenOutcome::Ok { command_id: ca, .. }, OpenOutcome::Ok { command_id: cb, .. }) =
            (a, b)
        else {
            panic!("expected Ok");
        };
        assert_ne!(ca, cb);
    }
}
