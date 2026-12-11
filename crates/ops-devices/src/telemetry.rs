//! Validated telemetry frames from devices.
//!
//! Machines and lockers report slot levels, temperatures, and counters
//! on a cadence and on demand. Validation is strict at the edge —
//! non-finite or out-of-range readings are rejected, not clamped, so a
//! flaky sensor surfaces in monitoring instead of silently poisoning
//! stock decisions.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use uuid::Uuid;

/// One device telemetry frame.
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetryFrame {
    /// Reporting device.
    pub device_id: Uuid,
    /// Device clock at capture.
    pub ts: DateTime<Utc>,
    /// Per-slot fill levels (0-100 percent or stock count, per venue
    /// convention; the key is the slot identifier).
    pub slot_levels: HashMap<String, u32>,
    /// Ambient compartment temperatures, °C.
    pub temperatures: HashMap<String, f64>,
}

/// Validation outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationError {
    /// A slot level was above 100.
    SlotLevelOutOfRange(String),
    /// A temperature reading was non-finite.
    NonFiniteTemperature(String),
}

impl TelemetryFrame {
    /// Validate the frame (levels within 0..=100, temperatures finite
    /// and physically plausible: -40..=85 °C covers vending/locker
    /// compartments).
    ///
    /// # Errors
    ///
    /// Returns the first violation found; fix-and-resubmit is the
    /// device contract.
    pub fn validate(&self) -> Result<(), ValidationError> {
        for (slot, level) in &self.slot_levels {
            if *level > 100 {
                return Err(ValidationError::SlotLevelOutOfRange(slot.clone()));
            }
        }
        for (compartment, temp) in &self.temperatures {
            if !temp.is_finite() || !(-40.0..=85.0).contains(temp) {
                return Err(ValidationError::NonFiniteTemperature(compartment.clone()));
            }
        }
        Ok(())
    }

    /// Slots at or below the restock threshold (0..=100 scale).
    #[must_use]
    pub fn slots_needing_restock(&self, threshold: u32) -> Vec<&str> {
        self.slot_levels
            .iter()
            .filter(|(_, level)| **level <= threshold)
            .map(|(slot, _)| slot.as_str())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> TelemetryFrame {
        TelemetryFrame {
            device_id: Uuid::new_v4(),
            ts: Utc::now(),
            slot_levels: HashMap::from([
                ("A1".to_string(), 100),
                ("A2".to_string(), 40),
                ("B1".to_string(), 5),
            ]),
            temperatures: HashMap::from([("ambient".to_string(), 21.5), ("cold".to_string(), 4.0)]),
        }
    }

    #[test]
    fn valid_frame_passes() {
        assert!(frame().validate().is_ok());
    }

    #[test]
    fn out_of_range_slot_is_rejected() {
        let mut f = frame();
        f.slot_levels.insert("A1".to_string(), 101);
        assert_eq!(
            f.validate(),
            Err(ValidationError::SlotLevelOutOfRange("A1".into()))
        );
    }

    #[test]
    fn non_finite_temperature_is_rejected() {
        let mut f = frame();
        f.temperatures.insert("cold".to_string(), f64::NAN);
        assert_eq!(
            f.validate(),
            Err(ValidationError::NonFiniteTemperature("cold".into()))
        );
    }

    #[test]
    fn implausible_temperature_is_rejected() {
        let mut f = frame();
        f.temperatures.insert("cold".to_string(), 90.0);
        assert!(f.validate().is_err());
    }

    #[test]
    fn restock_detection() {
        let f = frame();
        let mut low = f.slots_needing_restock(10);
        low.sort_unstable();
        assert_eq!(low, vec!["B1"]);
        assert!(f.slots_needing_restock(0).is_empty());
    }
}
