//! `TcnDriver` — hardware abstraction for TCN-style heated lockers.
//!
//! Everything locker-software builds against: door actuation, door
//! state, and per-zone temperature telemetry. The trait is the seam
//! between the platform and the vendor SDK:
//!
//! - today: [`SimTcnDriver`] (in-memory doors, scripted temps, fault
//!   injection) backs every test, the receiving/kiosk flows, and the
//!   touchscreen demo;
//! - when the TCN SDK arrives: implement this trait over it and swap
//!   the binding — no application rewrites.
//!
//! All methods are async (real drivers are I/O-bound: serial/HTTP to
//! the machine controller) and return [`DriverError`] so hardware
//! faults surface as values, never panics.
use std::collections::HashMap;

use async_trait::async_trait;

/// Why a driver operation failed.
#[derive(Debug, Clone, PartialEq)]
pub enum DriverError {
    /// Door does not exist on this machine.
    UnknownDoor(String),
    /// Door mechanically jammed / did not report open.
    DoorJammed(String),
    /// Zone is out of its safe range (hot-hold compliance).
    TempOutOfRange {
        /// Offending zone name.
        zone: String,
        /// Observed temperature in °C.
        celsius: f64,
    },
    /// Controller unreachable / timeout.
    Unreachable,
}

impl std::fmt::Display for DriverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownDoor(d) => write!(f, "unknown door: {d}"),
            Self::DoorJammed(d) => write!(f, "door jammed: {d}"),
            Self::TempOutOfRange { zone, celsius } => {
                write!(f, "zone {zone} out of safe range: {celsius:.1} °C")
            }
            Self::Unreachable => write!(f, "machine controller unreachable"),
        }
    }
}

impl std::error::Error for DriverError {}

/// A door's current mechanical state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoorState {
    /// Door latched shut.
    Closed,
    /// Door open (unlocked / unlatched).
    Open,
    /// Door in a fault state (jammed, sensor disagreement).
    Faulted,
}

/// One temperature reading from a hold zone.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneTemp {
    /// Zone identifier ("Z01", …).
    pub zone: String,
    /// Degrees Celsius.
    pub celsius: f64,
    /// Below the hot-hold floor (63 °C per FSMS-V1) — door must not
    /// receive allocations until a passing reading arrives.
    pub below_hold_floor: bool,
}

/// Hardware driver for a TCN-style heated locker machine.
#[async_trait]
pub trait TcnDriver: Send + Sync {
    /// Actuate a door open (customer collection / courier loading).
    async fn open_door(&self, door_id: &str) -> Result<DoorState, DriverError>;

    /// Read a door's mechanical state.
    async fn door_state(&self, door_id: &str) -> Result<DoorState, DriverError>;

    /// Read current temperatures for all hold zones.
    async fn zone_temps(&self) -> Result<Vec<ZoneTemp>, DriverError>;

    /// Whether this door may receive a new allocation (compliance gate:
    /// failing doors are auto-blocked until a passing reading arrives).
    async fn door_allocatable(&self, door_id: &str) -> Result<bool, DriverError>;
}

/// Simulated driver: in-memory doors + scripted zone temps + fault
/// injection. Construction is `pub` so brands can wire it for demos
/// and integration tests; production binds the real SDK driver.
#[derive(Debug, Default)]
pub struct SimTcnDriver {
    doors: std::sync::RwLock<HashMap<String, DoorState>>,
    /// Zone name → celsius. Scripted; fault injection mutates it.
    zones: std::sync::RwLock<HashMap<String, f64>>,
    /// Doors force-unallocatable (injected jam).
    jammed: std::sync::RwLock<std::collections::HashSet<String>>,
}

/// Hot-hold floor (FSMS-V1): below this a zone is non-compliant.
pub const HOT_HOLD_FLOOR_C: f64 = 63.0;

impl SimTcnDriver {
    /// Build a sim with `door_count` doors (labelled `D01`…, zero-padded)
    /// and `zone_count` zones (`Z01`…) all holding at a healthy 68 °C.
    #[must_use]
    pub fn new(door_count: usize, zone_count: usize) -> Self {
        let doors = (1..=door_count)
            .map(|i| (format!("D{i:02}"), DoorState::Closed))
            .collect();
        let zones = (1..=zone_count)
            .map(|i| (format!("Z{i:02}"), 68.0))
            .collect();
        Self {
            doors: std::sync::RwLock::new(doors),
            zones: std::sync::RwLock::new(zones),
            jammed: std::sync::RwLock::new(std::collections::HashSet::new()),
        }
    }

    /// Fault injection: jam a door (open fails, allocation blocked).
    ///
    /// # Panics
    ///
    /// Panics if the sim's internal lock is poisoned (a prior panic
    /// while holding it) — unrecoverable by design for a test double.
    pub fn jam_door(&self, door_id: &str) {
        self.jammed
            .write()
            .expect("sim lock")
            .insert(door_id.to_string());
    }

    /// Clear an injected jam.
    ///
    /// # Panics
    ///
    /// Panics if the sim's internal lock is poisoned (a prior panic
    /// while holding it) — unrecoverable by design for a test double.
    pub fn unjam_door(&self, door_id: &str) {
        self.jammed.write().expect("sim lock").remove(door_id);
    }

    /// Fault injection: force a zone's temperature (e.g. 55.0 °C to
    /// trip the hold floor).
    ///
    /// # Panics
    ///
    /// Panics if the sim's internal lock is poisoned (a prior panic
    /// while holding it) — unrecoverable by design for a test double.
    pub fn set_zone_temp(&self, zone: &str, celsius: f64) {
        self.zones
            .write()
            .expect("sim lock")
            .insert(zone.to_string(), celsius);
    }
}

#[async_trait]
#[allow(clippy::significant_drop_tightening)]
impl TcnDriver for SimTcnDriver {
    async fn open_door(&self, door_id: &str) -> Result<DoorState, DriverError> {
        // Jam check first — a jammed door refuses actuation entirely.
        if self.jammed.read().expect("sim lock").contains(door_id) {
            return Err(DriverError::DoorJammed(door_id.to_string()));
        }
        let state = {
            let mut doors = self.doors.write().expect("sim lock");
            let state = doors
                .get_mut(door_id)
                .ok_or_else(|| DriverError::UnknownDoor(door_id.to_string()))?;
            *state = DoorState::Open;
            *state
        };
        Ok(state)
    }

    async fn door_state(&self, door_id: &str) -> Result<DoorState, DriverError> {
        self.doors
            .read()
            .expect("sim lock")
            .get(door_id)
            .copied()
            .ok_or_else(|| DriverError::UnknownDoor(door_id.to_string()))
    }

    async fn zone_temps(&self) -> Result<Vec<ZoneTemp>, DriverError> {
        let zones = self.zones.read().expect("sim lock");
        Ok(zones
            .iter()
            .map(|(zone, celsius)| ZoneTemp {
                zone: zone.clone(),
                celsius: *celsius,
                below_hold_floor: *celsius < HOT_HOLD_FLOOR_C,
            })
            .collect())
    }

    async fn door_allocatable(&self, door_id: &str) -> Result<bool, DriverError> {
        if self.jammed.read().expect("sim lock").contains(door_id) {
            return Ok(false);
        }
        self.door_state(door_id).await?;
        // Zone compliance gates allocation: any zone below the floor
        // blocks ALL doors (whole-machine hold integrity).
        for temp in self.zone_temps().await? {
            if temp.below_hold_floor {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn open_close_roundtrip() {
        let sim = SimTcnDriver::new(4, 2);
        let state = sim.open_door("D02").await.unwrap();
        assert_eq!(state, DoorState::Open);
        assert_eq!(sim.door_state("D02").await.unwrap(), DoorState::Open);
        assert_eq!(sim.door_state("D03").await.unwrap(), DoorState::Closed);
    }

    #[tokio::test]
    async fn unknown_door_is_an_error() {
        let sim = SimTcnDriver::new(2, 1);
        assert!(matches!(
            sim.open_door("D99").await,
            Err(DriverError::UnknownDoor(_))
        ));
    }

    #[tokio::test]
    async fn jammed_door_fails_open_and_blocks_allocation() {
        let sim = SimTcnDriver::new(4, 2);
        sim.jam_door("D03");
        assert!(matches!(
            sim.open_door("D03").await,
            Err(DriverError::DoorJammed(_))
        ));
        assert!(!sim.door_allocatable("D03").await.unwrap());
        sim.unjam_door("D03");
        assert!(sim.door_allocatable("D03").await.unwrap());
    }

    #[tokio::test]
    async fn cold_zone_blocks_all_allocations() {
        let sim = SimTcnDriver::new(4, 2);
        assert!(sim.door_allocatable("D01").await.unwrap());
        sim.set_zone_temp("Z02", 55.0);
        assert!(!sim.door_allocatable("D01").await.unwrap());
        let temps = sim.zone_temps().await.unwrap();
        let z02 = temps.iter().find(|t| t.zone == "Z02").unwrap();
        assert!(z02.below_hold_floor);
        // Recovery: back above the floor re-opens allocation.
        sim.set_zone_temp("Z02", 66.0);
        assert!(sim.door_allocatable("D01").await.unwrap());
    }
}
