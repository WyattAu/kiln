//! Fulfilment strategy seam.
//!
//! Commerce-only brands ship parcels; the food-ops vertical fulfils by
//! dispatch-rider, vending-machine dispense, food-locker deposit, or
//! counter collection. This crate defines the strategy port so the
//! order pipeline stays fulfilment-agnostic: every mode implements
//! [`FulfilmentStrategy`], and the brand config selects which are
//! enabled (`food_*` feature gates).
//!
//! The existing parcel pipeline is the reference adapter (shipment);
//! the ops adapters (dispatch/machine/locker/collection) land with the
//! food-ops crates. Types are deliberately small and persistence-free —
//! repos and state machines stay in `ecom-db`/`ecom-worker`.

use chrono::{DateTime, Utc};

/// How an order is fulfilled.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FulfilmentMethod {
    /// Carrier shipment (the legacy commerce path).
    Shipment,
    /// Hand-off to a dispatched rider (last-mile delivery).
    Dispatch,
    /// Vending-machine dispense (order targets a machine + slot).
    Machine,
    /// Food-locker deposit with timed pickup.
    Locker,
    /// Counter/collection-point pickup.
    Collection,
}

/// A fulfilment request, produced by the order pipeline once payment
/// is confirmed.
#[derive(Debug, Clone)]
pub struct FulfilmentRequest {
    /// The order id.
    pub order_id: String,
    /// Chosen method.
    pub method: FulfilmentMethod,
    /// Destination address (shipment/dispatch), machine/locker id, or
    /// venue id (collection) — method-scoped.
    pub destination: String,
    /// Requested slot/window (locker booking, collection window);
    /// `None` for immediate fulfilment.
    pub slot: Option<Slot>,
    /// Items with fulfilment-relevant annotations (e.g. temperature
    /// class for lockers, slot index for machines).
    pub items: Vec<FulfilmentItem>,
}

/// A bookable fulfilment window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    /// Window start.
    pub from: DateTime<Utc>,
    /// Window end.
    pub until: DateTime<Utc>,
    /// Capacity key for booking (e.g. `locker:17:zone:cold`).
    pub resource: String,
}

/// A fulfilment-relevant line item.
#[derive(Debug, Clone)]
pub struct FulfilmentItem {
    /// Order line product/variant id.
    pub variant_id: String,
    /// Quantity.
    pub quantity: i64,
    /// Temperature class for hot/cold separation (`None` = ambient).
    pub temperature: Option<TemperatureClass>,
    /// Machine slot index (vending fulfilment only).
    pub slot_index: Option<i32>,
}

/// Locker/machine temperature separation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TemperatureClass {
    /// Ambient shelf.
    Ambient,
    /// Chilled (2–8 °C).
    Chilled,
    /// Heated hold.
    Hot,
}

/// Lifecycle status of a fulfilment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FulfilmentStatus {
    /// Requested, not yet accepted by the strategy.
    Pending,
    /// Accepted and queued (rider assigned, locker slot held…).
    Accepted,
    /// In progress (rider en route, machine dispensing…).
    InProgress,
    /// Completed (delivered, dispensed, collected).
    Completed,
    /// Cancelled before completion.
    Cancelled(String),
    /// Failed terminally.
    Failed(String),
}

/// Result of submitting a fulfilment request.
#[derive(Debug, Clone)]
pub struct FulfilmentOutcome {
    /// Strategy-local tracking reference (tracking number, dispatch id,
    /// locker code id, machine vend id).
    pub reference: String,
    /// Initial status.
    pub status: FulfilmentStatus,
}

/// Fulfilment strategy port — one implementation per method.
///
/// Async so adapters can hit repos/notifications (consistent with the
/// engine's port conventions in `ecom-http`).
#[async_trait::async_trait]
pub trait FulfilmentStrategy: Send + Sync {
    /// The method this strategy implements.
    fn method(&self) -> FulfilmentMethod;

    /// Submit a fulfilment request.
    ///
    /// # Errors
    ///
    /// Adapter-defined; transient failures should return `Err` so the
    /// caller retries, terminal rejection should be an `Outcome` with
    /// `Failed`.
    async fn submit(&self, request: &FulfilmentRequest) -> anyhow::Result<FulfilmentOutcome>;

    /// Query current status by tracking reference.
    ///
    /// # Errors
    ///
    /// Adapter-defined.
    async fn status(&self, reference: &str) -> anyhow::Result<FulfilmentStatus>;

    /// Attempt cancellation before completion.
    ///
    /// # Errors
    ///
    /// Adapter-defined; `false` = too far progressed to cancel.
    async fn cancel(&self, reference: &str) -> anyhow::Result<bool>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference adapter proving the port is implementable and its
    /// contract coherent — the shipment adapter mirrors this shape.
    struct StubShipment;

    #[async_trait::async_trait]
    impl FulfilmentStrategy for StubShipment {
        fn method(&self) -> FulfilmentMethod {
            FulfilmentMethod::Shipment
        }

        async fn submit(&self, _request: &FulfilmentRequest) -> anyhow::Result<FulfilmentOutcome> {
            Ok(FulfilmentOutcome {
                reference: "TRK-1".into(),
                status: FulfilmentStatus::Pending,
            })
        }

        async fn status(&self, _reference: &str) -> anyhow::Result<FulfilmentStatus> {
            Ok(FulfilmentStatus::Completed)
        }

        async fn cancel(&self, _reference: &str) -> anyhow::Result<bool> {
            Ok(true)
        }
    }

    #[tokio::test]
    async fn port_contract_round_trip() {
        let strategy = StubShipment;
        assert_eq!(strategy.method(), FulfilmentMethod::Shipment);
        let outcome = strategy
            .submit(&FulfilmentRequest {
                order_id: "o1".into(),
                method: FulfilmentMethod::Shipment,
                destination: "1 High St".into(),
                slot: None,
                items: vec![FulfilmentItem {
                    variant_id: "v1".into(),
                    quantity: 2,
                    temperature: None,
                    slot_index: None,
                }],
            })
            .await
            .expect("stub submits");
        assert_eq!(outcome.status, FulfilmentStatus::Pending);
        assert_eq!(
            strategy.status(&outcome.reference).await.unwrap(),
            FulfilmentStatus::Completed
        );
        assert!(strategy.cancel(&outcome.reference).await.unwrap());
    }
}
