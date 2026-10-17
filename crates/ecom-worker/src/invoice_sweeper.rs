//! Invoice sweeper: re-sends invoices for paid orders the confirm path
//! lost.
//!
//! `RESEARCH_LOOP` cycle 5, iteration 3. Every invoice send site swallows
//! failures (`if let Err(e)` + a warn): the payment pipeline, the crypto
//! poller, the bank-rail webhook, `PayPal`. That is *safe* only if something re-finds
//! paid-but-uninvoiced orders later — and the machinery for that
//! (`OrderRepo::find_paid_uninvoiced` + the ten-minute
//! `claim_invoice_delivery` lease) existed but was never wired to a
//! caller. This module is the caller.
//!
//! Without it, a lost invoice is permanent: the webhook replay path is
//! now idempotent-by-skip (cycle 2/3's ledger), so no provider retry
//! re-enters the send, and `confirm_payment`'s short-circuit means the
//! next paid event for the same order never re-tries either.
//!
//! The claim lease does the concurrency work: `claim` before send (a
//! ten-minute lease survives a crashed sender and is re-claimable),
//! `clear` on failure so the next cycle retries. `send_invoice_async`
//! re-checks idempotency itself (`invoice_number_for`), so a double
//! claim cannot double-send.

use sqlx::PgPool;

use crate::invoice_sender::InvoiceSender;
use crate::payment_poller::send_invoice_async;
use crate::shutdown::Shutdown;
use crate::worker_lock::WorkerLock;

/// Paid-but-uninvoiced orders older than this are swept. The send path's
/// own retries get a day before the sweeper treats the invoice as lost.
const GRACE_HOURS: i64 = 24;
/// Batch cap per hourly cycle — a backlog drains at a bounded, observable
/// rate.
const BATCH_CAP: i64 = 20;

/// Sweeps paid-but-uninvoiced orders through the claimed send path. See
/// the module docs.
pub struct InvoiceSweeper {
    pool: PgPool,
    sender: std::sync::Arc<InvoiceSender>,
    lock: Option<WorkerLock>,
}

impl InvoiceSweeper {
    /// Create the sweeper over the shared invoice sender.
    #[must_use]
    pub const fn new(pool: PgPool, sender: std::sync::Arc<InvoiceSender>) -> Self {
        Self {
            pool,
            sender,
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
        tracing::info!("Invoice sweeper started (3600s cycle)");
        loop {
            let locked = match &self.lock {
                Some(l) => l
                    .try_acquire("invoice_sweeper", 3600)
                    .await
                    .unwrap_or(false),
                None => true,
            };
            if locked {
                if let Err(e) = self.sweep().await {
                    tracing::warn!(error = %e, "invoice sweeper cycle failed");
                }
                if let Some(ref l) = self.lock {
                    l.release("invoice_sweeper").await;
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

    /// Re-send invoices for paid-but-uninvoiced orders. Returns the number
    /// successfully invoiced.
    async fn sweep(&self) -> anyhow::Result<usize> {
        let repo = ecom_db::repositories::order_repo::OrderRepo::new(self.pool.clone());
        let candidates = repo.find_paid_uninvoiced(BATCH_CAP, GRACE_HOURS).await?;

        if candidates.is_empty() {
            return Ok(0);
        }

        tracing::warn!(
            count = candidates.len(),
            "invoice sweeper: paid orders with no invoice — re-sending"
        );

        let mut sent = 0usize;
        for (order_id, _order_number, _email, _first_name, locale) in &candidates {
            // Claim (10-minute lease) → send → the send marks
            // `invoice_number`, which is the idempotency marker. A failed
            // send releases the claim so the next cycle retries.
            match repo.claim_invoice_delivery(*order_id).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => {
                    tracing::warn!(error = %e, order_id = %order_id, "invoice claim failed");
                    continue;
                }
            }

            match send_invoice_async(&self.sender, *order_id, locale, &self.pool).await {
                Ok(()) => sent += 1,
                Err(e) => {
                    tracing::error!(
                        error = %e,
                        order_id = %order_id,
                        "invoice sweeper: re-send failed — claim released for retry"
                    );
                    if let Err(clear_err) = repo.clear_invoice_delivery_claim(*order_id).await {
                        tracing::error!(error = %clear_err, order_id = %order_id, "claim clear failed");
                    }
                }
            }
        }

        Ok(sent)
    }
}
