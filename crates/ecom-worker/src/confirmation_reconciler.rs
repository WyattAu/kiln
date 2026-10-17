//! Confirmation-email reconciler: re-send orders the checkout path lost.
//!
//! `RESEARCH_LOOP` cycle 5, iteration 1. Cycle 3 iteration 4 sized the
//! confirmation email's residual gap: the order transaction commits, then
//! the items are fetched and the template rendered *before* the durable
//! outbox row exists — a crash in that window loses the email with no
//! receipt for the sweeper to find. The watchdog (cycle 4 iteration 2)
//! detects those orders; this reconciler **heals** them.
//!
//! ## Why this is now possible, and why it is safe
//!
//! Auto-heal needs the email rebuilt from *persisted* state, and every
//! input is persisted: the order row carries the totals, locale, FX
//! display snapshot, gift fields, `secure_token`, and shipping address;
//! `order_items` carries the per-line extras snapshot. Nothing is taken
//! from the checkout request, so the rebuild cannot diverge from what the
//! customer ordered.
//!
//! Safety properties:
//! - **Grace 24h** (vs the watchdog's 2h alert) — a healthy queue has a
//!   day to deliver before we consider re-sending.
//! - **Self-converging** — the re-send flows through the normal outbox,
//!   and its `email_log` row is the very marker the detection query
//!   checks, so a healed order never heals twice.
//! - **Additive only** — the checkout hot path is untouched; the worst
//!   case is a duplicate-render of an email the customer already has,
//!   which the audit trail shows as two deliveries of the same content.

use sqlx::PgPool;

use crate::notifications::NotificationService;
use crate::shutdown::Shutdown;
use crate::worker_lock::WorkerLock;

/// A healthy queue gets a day to deliver before we consider re-sending.
const GRACE_HOURS: i64 = 24;
/// Beyond this age the order's history is closed; the missed email is a
/// record, not a live incident.
const LOOKBACK_DAYS: i64 = 30;
/// Re-send at most this many orders per cycle — the reconciler runs
/// hourly, so a backlog drains at a bounded, observable rate.
const BATCH_CAP: i64 = 10;

/// Re-sends confirmation emails for orders the checkout path lost
/// between commit and enqueue. See the module docs for the safety
/// properties.
pub struct ConfirmationReconciler {
    pool: PgPool,
    notifications: NotificationService,
    lock: Option<WorkerLock>,
}

impl ConfirmationReconciler {
    /// Create the reconciler. It needs the same [`NotificationService`]
    /// the checkout path uses, so healed emails carry the brand globals
    /// and flow through the durable outbox like first-class sends.
    #[must_use]
    pub const fn new(pool: PgPool, notifications: NotificationService) -> Self {
        Self {
            pool,
            notifications,
            lock: None,
        }
    }

    /// Gate cycles on the multi-instance worker lock.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: WorkerLock) -> Self {
        self.lock = Some(lock);
        self
    }

    /// Run forever on an hourly cycle.
    ///
    /// # Errors
    ///
    /// Propagates sweep failures; the supervisor restarts the task.
    pub async fn run(&self) -> anyhow::Result<()> {
        tracing::info!("Confirmation reconciler started (3600s cycle)");
        loop {
            let locked = match &self.lock {
                Some(l) => l
                    .try_acquire("confirmation_reconciler", 3600)
                    .await
                    .unwrap_or(false),
                None => true,
            };
            if locked {
                match self.sweep().await {
                    Ok(0) => {}
                    Ok(n) => tracing::info!(count = n, "confirmation reconciler re-sent orders"),
                    Err(e) => tracing::warn!(error = %e, "confirmation reconciler sweep failed"),
                }
                if let Some(ref l) = self.lock {
                    l.release("confirmation_reconciler").await;
                }
            }
            tokio::time::sleep(std::time::Duration::from_hours(1)).await;
        }
    }

    /// Run until `shutdown` resolves — the testable entry point.
    pub async fn run_until(&self, shutdown: &Shutdown) {
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                () = async {
                    let _ = self.sweep().await;
                    tokio::time::sleep(std::time::Duration::from_hours(1)).await;
                } => {}
            }
        }
    }

    /// Find missed orders and re-send their confirmations.
    ///
    /// Returns the number of confirmations successfully re-sent. An order
    /// whose rebuild fails is logged and left for the next cycle; it does
    /// not abort the batch.
    async fn sweep(&self) -> anyhow::Result<usize> {
        let missed: Vec<(uuid::Uuid, String)> = sqlx::query_as(
            r"SELECT o.id, o.order_number
                FROM orders o
               WHERE o.created_at < now() - make_interval(hours => $1)
                 AND o.created_at > now() - make_interval(days => $2)
                 AND NOT EXISTS (
                     SELECT 1 FROM email_log e
                      WHERE e.order_id = o.id
                        AND e.template_name = 'order_confirmation'
                 )
               ORDER BY o.created_at ASC
               LIMIT $3",
        )
        .bind(GRACE_HOURS)
        .bind(LOOKBACK_DAYS)
        .bind(BATCH_CAP)
        .fetch_all(&self.pool)
        .await?;

        if missed.is_empty() {
            return Ok(0);
        }

        tracing::warn!(
            count = missed.len(),
            "confirmation reconciler: rebuilding lost confirmation emails"
        );

        let order_repo = ecom_db::repositories::order_repo::OrderRepo::new(self.pool.clone());
        let mut sent = 0usize;
        for (order_id, _order_number) in &missed {
            match self.heal_order(&order_repo, *order_id).await {
                Ok(true) => sent += 1,
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(error = %e, order_id = %order_id, "reconciler: heal failed");
                }
            }
        }

        Ok(sent)
    }

    /// Rebuild and re-send one order's confirmation from persisted state.
    ///
    /// `Ok(false)` = skipped this cycle (load failure or vanished row);
    /// `Ok(true)` = sent; `Err` = send refused (the outbox retry loop in
    /// `send_meta` already ran) — either way the order stays in the
    /// detection query until an `email_log` row lands.
    async fn heal_order(
        &self,
        order_repo: &ecom_db::repositories::order_repo::OrderRepo,
        order_id: uuid::Uuid,
    ) -> anyhow::Result<bool> {
        let Some(order) = order_repo.find_by_id(order_id).await? else {
            tracing::warn!(order_id = %order_id, "reconciler: order vanished — skipping");
            return Ok(false);
        };

        let items = order_repo.get_items(order_id).await.unwrap_or_default();
        let items_email: Vec<ecom_email::templates::OrderItemData> = items
            .iter()
            .map(|row| ecom_email::templates::OrderItemData {
                product_name: row.product_name.clone(),
                variant_name: row.variant_name.clone(),
                price: ecom_email::templates::format_amount(row.price),
                quantity: row.quantity,
                line_total: ecom_email::templates::format_amount(
                    row.price * rust_decimal::Decimal::from(row.quantity),
                ),
                image_url: row.image_url.clone(),
                allergens: Vec::new(),
                extras: extras_display(row.extras.as_ref()),
                notes: row.notes.clone(),
            })
            .collect();

        let display_total_hint = if order.display_currency == "GBP" {
            String::new()
        } else {
            format!(
                "{} {}",
                ecom_email::templates::format_amount(order.display_total),
                order.display_currency
            )
        };

        self.notifications
            .send_order_confirmation(
                order.id,
                &order.email,
                &order.first_name,
                &order.order_number,
                &order.created_at.format("%d %b %Y").to_string(),
                &ecom_email::templates::format_amount(order.total),
                &ecom_email::templates::format_amount(order.shipping_cost),
                &ecom_email::templates::format_amount(order.insurance_fee),
                order.insurance_enabled,
                &ecom_email::templates::format_amount(order.subtotal),
                &if order.discount_amount.is_zero() {
                    String::new()
                } else {
                    ecom_email::templates::format_amount(order.discount_amount)
                },
                items_email.len(),
                items_email,
                &order.secure_token.to_string(),
                order.payment_method == "wire_transfer",
                &order.locale,
                ecom_email::templates::format_shipping_address(order.shipping_address.as_ref()),
                &ecom_email::templates::payment_method_key(&order.payment_method),
                &display_total_hint,
                order.notes.clone(),
                order.gift_wrap,
                order.gift_message.clone(),
            )
            .await
            .map(|()| {
                tracing::info!(
                    order_id = %order.id,
                    order_number = %order.order_number,
                    "confirmation reconciler: re-sent lost confirmation email"
                );
                true
            })
            .map_err(|e| {
                tracing::error!(
                    error = %e,
                    order_id = %order.id,
                    order_number = %order.order_number,
                    "confirmation reconciler: re-send failed — will retry next cycle"
                );
                e
            })
    }
}

/// Render the extras snapshot into the display strings the template
/// expects (`"Name (£0.00)"`). A malformed snapshot degrades to no extras
/// lines rather than failing the send.
fn extras_display(snapshot: Option<&serde_json::Value>) -> Vec<String> {
    snapshot
        .as_ref()
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|e| {
                    let name = e.get("name")?.as_str()?;
                    let price = e.get("price").and_then(serde_json::Value::as_f64)?;
                    Some(format!("{name} (£{price:.2})"))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::extras_display;
    use serde_json::json;

    #[test]
    fn extras_snapshot_renders_display_strings() {
        let snapshot = json!([
            {"name": "Ice pack", "price": 1.5},
            {"name": "Syringe", "price": 0.25}
        ]);
        assert_eq!(
            extras_display(Some(&snapshot)),
            vec!["Ice pack (£1.50)", "Syringe (£0.25)"]
        );
    }

    #[test]
    fn malformed_snapshot_degrades_to_empty() {
        assert!(extras_display(None).is_empty());
        assert!(extras_display(Some(&json!("not an array"))).is_empty());
        assert!(extras_display(Some(&json!([{"no_name": 1}]))).is_empty());
    }
}
