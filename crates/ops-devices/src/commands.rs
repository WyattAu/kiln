//! Device command queue: idempotent enqueue, claim, ack, reclaim.
//!
//! At-least-once delivery with idempotent command ids (clients dedupe
//! on `command_id`); a device that never acks has its commands
//! reclaimed after a visibility timeout and re-offered. Pure in-memory
//! implementation behind a clean port — the durable Postgres store
//! (see [`crate::schema`]) mirrors the same semantics.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use uuid::Uuid;

/// Command kinds a device can execute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandKind {
    /// Dispense a slot's contents (vending).
    Vend,
    /// Open a locker door.
    Unlock,
    /// Set the status LED pattern.
    Led,
    /// Request an immediate telemetry frame.
    Poll,
}

impl CommandKind {
    /// Wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vend => "vend",
            Self::Unlock => "unlock",
            Self::Led => "led",
            Self::Poll => "poll",
        }
    }
}

/// Lifecycle of a device command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandStatus {
    /// Queued, waiting for the device to poll.
    Pending,
    /// Delivered to the device; awaiting ack.
    Delivered,
    /// Device confirmed execution.
    Acked,
    /// Device reported failure.
    Failed,
}

impl CommandStatus {
    /// Wire string for persistence and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Delivered => "delivered",
            Self::Acked => "acked",
            Self::Failed => "failed",
        }
    }
}

/// A queued device command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCommand {
    /// Idempotent command id — devices dedupe replays on this.
    pub command_id: Uuid,
    /// Target device.
    pub device_id: Uuid,
    /// What to do.
    pub kind: CommandKind,
    /// JSON payload (slot index, door id, LED pattern…).
    pub payload: serde_json::Value,
    /// Current status.
    pub status: CommandStatus,
    /// When the command was created.
    pub created_at: DateTime<Utc>,
}

/// In-memory command store (tests, single-replica, and the reference
/// semantics for the durable store).
#[derive(Debug, Default)]
pub struct DeviceCommandStore {
    commands: HashMap<Uuid, DeviceCommand>,
    /// When each delivered command was handed out (visibility clock).
    delivered_at: HashMap<Uuid, Instant>,
}

impl DeviceCommandStore {
    /// New empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a command. Idempotent by `command_id`: re-enqueueing an
    /// existing id is a no-op (producers may retry safely).
    pub fn enqueue(&mut self, command: DeviceCommand) {
        self.commands.entry(command.command_id).or_insert(command);
    }

    /// Hand the device its next pending command (marks it `Delivered`).
    pub fn next_for_device(&mut self, device_id: Uuid) -> Option<DeviceCommand> {
        let command_id = self
            .commands
            .values()
            .find(|c| c.device_id == device_id && c.status == CommandStatus::Pending)?
            .command_id;
        let command = self.commands.get_mut(&command_id)?;
        command.status = CommandStatus::Delivered;
        self.delivered_at.insert(command_id, Instant::now());
        Some(command.clone())
    }

    /// Acknowledge successful execution.
    pub fn ack(&mut self, command_id: Uuid) -> bool {
        match self.commands.get_mut(&command_id) {
            Some(c) if c.status == CommandStatus::Delivered => {
                c.status = CommandStatus::Acked;
                self.delivered_at.remove(&command_id);
                true
            }
            _ => false,
        }
    }

    /// Report execution failure (terminal).
    pub fn fail(&mut self, command_id: Uuid) -> bool {
        match self.commands.get_mut(&command_id) {
            Some(c) if c.status == CommandStatus::Delivered => {
                c.status = CommandStatus::Failed;
                self.delivered_at.remove(&command_id);
                true
            }
            _ => false,
        }
    }

    /// Reclaim commands delivered but never acked within `timeout`
    /// (device presumed rebooted/offline). Returns the count re-queued.
    pub fn reclaim_unacked(&mut self, timeout: Duration) -> usize {
        let now = Instant::now();
        let stale: Vec<Uuid> = self
            .delivered_at
            .iter()
            .filter(|(_, at)| now.duration_since(**at) > timeout)
            .map(|(id, _)| *id)
            .collect();
        for id in &stale {
            if let Some(c) = self.commands.get_mut(id) {
                c.status = CommandStatus::Pending;
            }
            self.delivered_at.remove(id);
        }
        stale.len()
    }

    /// Number of commands in the store (observability/tests).
    #[must_use]
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    /// Whether the store is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Inspect a command (tests).
    #[must_use]
    pub fn get(&self, command_id: Uuid) -> Option<&DeviceCommand> {
        self.commands.get(&command_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn command(device: Uuid, kind: CommandKind) -> DeviceCommand {
        DeviceCommand {
            command_id: Uuid::now_v7(),
            device_id: device,
            kind,
            payload: json!({"slot": 3}),
            status: CommandStatus::Pending,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn enqueue_is_idempotent_by_command_id() {
        let mut store = DeviceCommandStore::new();
        let device = Uuid::new_v4();
        let c = command(device, CommandKind::Vend);
        let same_id = c.clone();
        store.enqueue(c);
        store.enqueue(same_id);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn deliver_ack_round_trip() {
        let mut store = DeviceCommandStore::new();
        let device = Uuid::new_v4();
        store.enqueue(command(device, CommandKind::Unlock));
        let delivered = store.next_for_device(device).expect("command delivered");
        assert_eq!(delivered.status, CommandStatus::Delivered);
        assert!(store.ack(delivered.command_id));
        assert_eq!(
            store.get(delivered.command_id).map(|c| c.status),
            Some(CommandStatus::Acked)
        );
        // Double-ack is rejected.
        assert!(!store.ack(delivered.command_id));
        // Nothing left pending.
        assert!(store.next_for_device(device).is_none());
    }

    #[test]
    fn reclaim_requeues_unacked() {
        let mut store = DeviceCommandStore::new();
        let device = Uuid::new_v4();
        store.enqueue(command(device, CommandKind::Poll));
        let delivered = store.next_for_device(device).expect("delivered");

        // Nothing to reclaim inside the window.
        assert_eq!(store.reclaim_unacked(Duration::from_secs(60)), 0);

        // Backdate the delivery beyond the window.
        let backdated = Instant::now()
            .checked_sub(Duration::from_secs(120))
            .expect("120s always fits in Instant");
        *store
            .delivered_at
            .get_mut(&delivered.command_id)
            .expect("delivery timestamp") = backdated;
        assert_eq!(store.reclaim_unacked(Duration::from_secs(60)), 1);
        assert_eq!(
            store.get(delivered.command_id).map(|c| c.status),
            Some(CommandStatus::Pending)
        );

        // Device polls again and gets the same idempotent command id.
        let again = store.next_for_device(device).expect("re-delivered");
        assert_eq!(again.command_id, delivered.command_id);
    }

    #[test]
    fn fail_is_terminal_for_delivered() {
        let mut store = DeviceCommandStore::new();
        let device = Uuid::new_v4();
        store.enqueue(command(device, CommandKind::Vend));
        let delivered = store.next_for_device(device).expect("delivered");
        assert!(store.fail(delivered.command_id));
        assert_eq!(
            store.get(delivered.command_id).map(|c| c.status),
            Some(CommandStatus::Failed)
        );
    }

    #[test]
    fn devices_do_not_see_each_others_commands() {
        let mut store = DeviceCommandStore::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        store.enqueue(command(a, CommandKind::Vend));
        assert!(store.next_for_device(b).is_none());
    }
}
