//! Outbound webhook emission (G-PLATFORM-01).
//!
//! Enqueues a delivery per enabled endpoint. Best-effort and
//! non-blocking from the caller's perspective: endpoint lookup and
//! enqueue failures are logged, never propagated — a webhook outage
//! must not fail a payment path.

use sqlx::PgPool;
use uuid::Uuid;

use ecom_db::repositories::merchant_webhook_repo::MerchantWebhookRepo;

/// Enqueue `event_type` (e.g. `order.paid`) with an order payload.
pub async fn emit_order_event(
    pool: PgPool,
    event_type: &str,
    order_id: Uuid,
) {
    let repo = MerchantWebhookRepo::new(pool.clone());
    let endpoints = match repo.enabled_for_event(event_type).await {
        Ok(e) => e,
        Err(error) => {
            tracing::warn!(%error, %event_type, "webhook endpoint lookup failed");
            return;
        }
    };
    if endpoints.is_empty() {
        return;
    }
    // Order snapshot as the delivery payload.
    let payload = match sqlx::query_as::<_, (serde_json::Value,)>(
        r"SELECT to_jsonb(o) FROM orders o WHERE o.id = $1",
    )
    .bind(order_id)
    .fetch_optional(&pool)
    .await
    {
        Ok(Some((v,))) => v,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(%error, %order_id, "webhook payload lookup failed");
            return;
        }
    };
    for endpoint in endpoints {
        if let Err(error) = repo.enqueue(endpoint.id, event_type, &payload).await {
            tracing::warn!(%error, endpoint = %endpoint.id, %event_type,
                           "webhook delivery enqueue failed");
        }
    }
}
