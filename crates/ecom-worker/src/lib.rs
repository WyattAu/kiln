//! Background worker: payment polling, subscription billing, cleanup tasks, email queue.

pub mod abandoned_cart_worker;
pub mod affiliate_worker;
pub mod alert_evaluator;
pub mod batch_expiry_worker;
pub mod capi_worker;
pub mod confirmation_reconciler;
pub mod confirmation_watchdog;
pub mod data_retention;
pub mod dynamic_pricing;
pub mod email_log_writer;
pub mod email_marketing_worker;
pub mod email_queue;
pub mod embedding_backfill;
pub mod event_publisher;
pub mod feature_check;
pub mod fulfilment_adapters;
pub mod fx_rate_refresh;
pub mod invoice_generator;
pub mod invoice_sender;
pub mod job_queue;
pub mod notifications;
pub mod ops_alerts;
pub mod outbox_sweeper;
pub mod payment_poller;
pub mod promo_mint;
pub mod quant_desk;
pub mod regulatory_scanner;
pub mod reorder_reminder;
pub mod reservation_timeout_worker;
pub mod review_nudge;
pub mod scheduled_order_releaser;
pub mod shutdown;
pub mod stock_batch_refill;
pub mod stock_release;
pub mod subscription_worker;
#[cfg(feature = "delivery")]
pub mod temp_monitor;

pub mod worker_lock;

pub use abandoned_cart_worker::{AbandonedCartConfig, AbandonedCartWorker};
pub use batch_expiry_worker::{BatchExpiryConfig, BatchExpiryWorker};
pub use capi_worker::{CapiConfig, CapiWorker};
pub use data_retention::DataRetentionWorker;
pub use dynamic_pricing::{DynamicPricingConfig, DynamicPricingWorker};
pub use email_queue::{EmailQueue, EmailSender};
pub use fx_rate_refresh::{FxRateRefreshConfig, FxRateRefreshWorker};
pub use invoice_generator::{InvoiceData, InvoiceLineItem};
pub use invoice_sender::{BrandInfo, InvoiceSender, SharedInvoiceSender, assemble_invoice_data};
pub use job_queue::JobQueue;
pub use notifications::NotificationService;
pub use payment_poller::PaymentPoller;
pub use regulatory_scanner::{RegulatoryScanConfig, RegulatoryScanner};
pub use reorder_reminder::{ReorderReminderConfig, ReorderReminderWorker};
pub use review_nudge::{ReviewNudgeCandidate, ReviewNudgeConfig, ReviewNudgeWorker};
pub use scheduled_order_releaser::{ReleaserConfig, ScheduledOrderReleaser};
pub use subscription_worker::{SubscriptionWorker, SubscriptionWorkerConfig};
