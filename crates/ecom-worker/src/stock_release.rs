//! Re-export: the atomic release moved to `ecom-db` so HTTP and worker
//! paths share one exactly-once implementation.

pub use ecom_db::repositories::stock_repo::release_order_reservations;
