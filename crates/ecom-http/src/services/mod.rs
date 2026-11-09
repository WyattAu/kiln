//! Service-layer modules (business logic shared across routes).

pub(crate) mod allowance_checkout;
pub mod batch_service;
pub mod fraud_engine;
pub mod fsms;
pub mod fused_search;
pub mod geocode;
pub mod locker_door;
pub mod payment_pipeline;
pub mod payment_reconciler;
pub mod route_optimizer;
pub mod scheduling;
pub mod semantic_search;
pub mod status_push;
pub mod webhook_emit;
pub mod stock_service;
pub mod telegram;
