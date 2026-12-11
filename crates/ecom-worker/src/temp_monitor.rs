//! Hold-temperature monitor for heated lockers (FSMS-V1).
//!
//! Polls the installed [`TcnDriver`] on a fixed cycle and records an
//! FSMS-05 `temp_excursion` row whenever a hold zone crosses below the
//! 63 °C floor — on the *transition* into non-compliance, not every
//! poll (one excursion = one row, recovery noted on the next passing
//! reading). Also feeds the allocation gate: a failing zone blocks all
//! door allocations until recovery (see `SimTcnDriver::door_allocatable`
//! and the real driver's equivalent).
//!
//! Spawned by brands only when a driver is installed (`food_vending` +
//! SDK driver or the simulator for staging/demos). Without a driver the
//! worker does not exist and nothing runs.
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use ops_devices::driver::{HOT_HOLD_FLOOR_C, TcnDriver};

use crate::shutdown::Shutdown;

/// Background hold-temperature monitor (see module docs).
pub struct TempMonitor {
    pool: sqlx::PgPool,
    driver: Arc<dyn TcnDriver>,
    config: TempMonitorConfig,
}

#[derive(Debug, Clone)]
/// Monitor tuning.
pub struct TempMonitorConfig {
    /// Poll interval in seconds (default: 300 = 5 min, matching the
    /// FSMS manual's 5-min sampling during service).
    pub interval_secs: u64,
}

impl Default for TempMonitorConfig {
    fn default() -> Self {
        Self { interval_secs: 300 }
    }
}

impl TempMonitor {
    #[must_use]
    /// Create the monitor over a driver.
    pub fn new(pool: sqlx::PgPool, driver: Arc<dyn TcnDriver>, config: TempMonitorConfig) -> Self {
        Self {
            pool,
            driver,
            config,
        }
    }

    /// Run forever (start-up default).
    /// Poll forever.
    ///
    /// # Errors
    ///
    /// Never returns an error in practice — cycles log and continue.
    pub async fn run(&self) {
        let shutdown = Shutdown::new();
        self.run_until(&shutdown).await;
    }

    /// Poll until `shutdown` is signalled (honored between cycles).
    /// Poll until `shutdown` is signalled (honored between cycles).
    pub async fn run_until(&self, shutdown: &Shutdown) {
        tracing::info!(
            interval_secs = self.config.interval_secs,
            hold_floor_c = HOT_HOLD_FLOOR_C,
            "temperature monitor started"
        );
        let mut interval =
            tokio::time::interval(Duration::from_secs(self.config.interval_secs.max(5)));
        // Zones currently below the floor (dedup: one row per excursion).
        let mut excursed: HashSet<String> = HashSet::new();
        loop {
            tokio::select! {
                _ = interval.tick() => {},
                () = shutdown.cancelled() => {
                    tracing::info!("temperature monitor draining on shutdown");
                    return;
                }
            }
            match self.driver.zone_temps().await {
                Ok(temps) => {
                    for t in temps {
                        if t.below_hold_floor {
                            if excursed.insert(t.zone.clone()) {
                                // Transition into non-compliance — record.
                                let observed =
                                    rust_decimal::Decimal::try_from(t.celsius).unwrap_or_default();
                                let detail = format!(
                                    "hold zone {} at {c:.1} °C — below the {HOT_HOLD_FLOOR_C} °C floor; \
                                     door allocations blocked until recovery",
                                    t.zone,
                                    c = t.celsius
                                );
                                let event = ecom_db::repositories::fsms_repo::FsmsEvent {
                                    zone: Some(t.zone.clone()),
                                    observed_celsius: Some(observed),
                                    detail,
                                    ..Default::default()
                                };
                                match ecom_db::repositories::fsms_repo::record(
                                    &self.pool,
                                    ecom_db::repositories::fsms_repo::FsmsKind::TempExcursion,
                                    event,
                                )
                                .await
                                {
                                    Ok(_) => {
                                        tracing::warn!(zone = %t.zone, celsius = t.celsius, "FSMS-05: hold temperature excursion");
                                    }
                                    Err(e) => {
                                        tracing::error!(error = %e, "FSMS excursion row write failed");
                                    }
                                }
                            }
                        } else {
                            // Recovery — clear the dedup so a future
                            // excursion records anew.
                            excursed.remove(&t.zone);
                        }
                    }
                }
                Err(e) => {
                    // Driver unreachable: do not spam evidence rows —
                    // the machine's connectivity is an ops problem.
                    tracing::warn!(error = %e, "temperature monitor: driver unreachable");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ops_devices::driver::SimTcnDriver;
    use std::sync::Arc;

    /// The sim driver implements the trait — the monitor must compile
    /// and cycle against it. Full excursion-row assertions need a live
    /// DB (integration); here we prove the loop runs and drains.
    #[tokio::test]
    async fn cycles_against_sim_and_drains() {
        let sim = Arc::new(SimTcnDriver::new(4, 2));
        let monitor = TempMonitor::new(
            sqlx::postgres::PgPool::connect("postgres://invalid")
                .await
                .unwrap_or_else(|_| {
                    // Pool creation against an invalid URL fails; build an
                    // empty lazy pool instead — the cycle only touches the
                    // DB on an excursion, and the sim starts healthy.
                    sqlx::PgPool::connect_lazy("postgres://invalid").unwrap()
                }),
            sim,
            TempMonitorConfig { interval_secs: 5 },
        );
        let shutdown = Shutdown::new();
        let s2 = shutdown.clone();
        let task = tokio::spawn(async move { monitor.run_until(&s2).await });
        // Let one cycle tick, then drain.
        tokio::time::sleep(Duration::from_secs(1)).await;
        shutdown.shutdown();
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("monitor must drain on shutdown")
            .unwrap();
    }
}
