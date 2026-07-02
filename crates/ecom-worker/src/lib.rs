//! Background worker: payment polling, subscription billing, cleanup tasks, email queue.

pub mod abandoned_cart_worker;
pub mod capi_worker;
pub mod data_retention;
pub mod dynamic_pricing;
pub mod email_queue;
pub mod job_queue;
pub mod notifications;
pub mod payment_poller;
pub mod regulatory_scanner;
pub mod reorder_reminder;
pub mod subscription_worker;

pub use abandoned_cart_worker::{AbandonedCartConfig, AbandonedCartWorker};
pub use capi_worker::{CapiConfig, CapiWorker};
pub use data_retention::DataRetentionWorker;
pub use dynamic_pricing::{DynamicPricingConfig, DynamicPricingWorker};
pub use email_queue::{EmailQueue, EmailSender};
pub use job_queue::JobQueue;
pub use notifications::NotificationService;
pub use payment_poller::PaymentPoller;
pub use regulatory_scanner::{RegulatoryScanConfig, RegulatoryScanner};
pub use reorder_reminder::{ReorderReminderConfig, ReorderReminderWorker};
pub use subscription_worker::{SubscriptionWorker, SubscriptionWorkerConfig};
