//! Admin terminal feed: single-poller broadcast fanout.
//!
//! One poller task diffs orders/payments/refunds/alerts (5s tick) and the
//! ticker stats (15s tick) ONCE, then broadcasts typed events to every
//! connected admin via a [`ws_kit::hub::BroadcastHub`]. Connections become
//! cheap subscribers (a bounded receive buffer) instead of running their
//! own query loops — the previous per-connection design multiplied DB
//! queries and JSON buffers by the number of open admin terminals, which
//! was the measured memory/DB hot spot during admin storms.
//!
//! Wire contract (SSE event names + payload shapes) is unchanged from the
//! per-connection implementation: `order`, `payment`, `refund`, `alert`,
//! `ticker` (+ SSE keepalive at the transport layer).
//!
//! Warm start: a fresh connection replays the last 60s of activity with a
//! one-shot query, then switches to live hub events (an overlap of at most
//! one poll tick is possible and harmless for a blotter display).

use sqlx::postgres::PgPool;
use std::time::Duration;
use uuid::Uuid;
use ws_kit::hub::BroadcastHub;

/// A pre-encoded SSE frame on the admin feed: `event` is the SSE event
/// name (`order`/`payment`/`refund`/`alert`/`ticker`), `data` the JSON
/// payload exactly as the per-connection implementation emitted it.
#[derive(Clone, serde::Serialize)]
pub struct AdminFeedEvent {
    /// SSE event name.
    pub event: &'static str,
    /// Pre-serialized JSON payload.
    pub data: String,
}

/// Broadcast hub for the admin feed. Cheap to clone.
#[derive(Clone)]
pub struct AdminFeedHub {
    hub: BroadcastHub<AdminFeedEvent>,
}

impl AdminFeedHub {
    #[must_use]
    pub fn new() -> Self {
        Self {
            hub: BroadcastHub::new(256),
        }
    }

    /// Subscribe to live feed events.
    #[must_use]
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<AdminFeedEvent> {
        self.hub.subscribe()
    }

    /// Publish an event to every subscriber. Fails only when there are no
    /// subscribers (no-op for the feed).
    pub fn broadcast(&self, event: AdminFeedEvent) {
        let _ = self.hub.broadcast(event);
    }

    /// Number of live receivers (for metrics/snapshots).
    #[must_use]
    pub fn receiver_count(&self) -> usize {
        self.hub.receiver_count()
    }
}

impl Default for AdminFeedHub {
    fn default() -> Self {
        Self::new()
    }
}

/// The single feed poller: diffs the four feeds and broadcasts changes,
/// plus the 15s ticker. Spawn exactly once (binary startup).
///
/// Cursor contract unchanged: `(updated_at, id)` tuple cursors so a poll
/// can never skip or duplicate rows, even when many rows share a stamp.
#[allow(clippy::too_many_lines)]
pub async fn run_feed_poller(pool: PgPool, hub: AdminFeedHub) -> Result<(), sqlx::Error> {
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    let mut ticker_tick = tokio::time::interval(Duration::from_secs(15));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker_tick.tick().await; // skip the immediate tick; first poll emits below

    // Cursors start at "now minus 60s" — matches the warm-start window, so
    // the first broadcast continues seamlessly from the connection replay.
    let boot = chrono::Utc::now() - chrono::Duration::seconds(60);
    let boot_cursor: (chrono::DateTime<chrono::Utc>, Uuid) = (boot, Uuid::nil());
    let mut order_cursor = boot_cursor;
    let mut payment_cursor = boot_cursor;
    let mut refund_cursor = boot_cursor;
    let mut alert_cursor = boot_cursor;

    loop {
        tokio::select! {
            _ = tick.tick() => {
                // ── Orders ─────────────────────────────────────────
                // Cast outputs MUST be aliased: Postgres names an unaliased
                // cast output after its source column, so `id, id::text`
                // yields two outputs named `id` and any `ORDER BY id` is
                // ambiguous at parse time (42702, silent feed death 2026-09).
                match sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, Uuid, String, String, String, String)>(
                    r"SELECT updated_at, id, id::text AS id_text, order_number, status::text, total::text
                         FROM orders
                        WHERE (updated_at, id) > ($1, $2)
                        ORDER BY updated_at ASC, id ASC
                        LIMIT 25",
                )
                .bind(order_cursor.0)
                .bind(order_cursor.1)
                .fetch_all(&pool)
                .await
                {
                    Ok(rows) => {
                        for (ts, id, id_str, order_number, status, total) in rows {
                            order_cursor = (ts, id);
                            hub.broadcast(AdminFeedEvent {
                                event: "order",
                                data: serde_json::json!({"id": id_str, "order_number": order_number, "status": status, "total": total, "ts": ts.to_rfc3339()}).to_string(),
                            });
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, feed = "orders", "admin feed: diff query failed; live feed degraded");
                    }
                }

                // ── Crypto payments ────────────────────────────────
                match sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, Uuid, String, String, String, String, Option<String>)>(
                    r"SELECT updated_at, id, id::text AS id_text, order_id::text AS order_id_text, coin::text, status::text, tx_hash
                         FROM payments
                        WHERE (updated_at, id) > ($1, $2)
                        ORDER BY updated_at ASC, id ASC
                        LIMIT 25",
                )
                .bind(payment_cursor.0)
                .bind(payment_cursor.1)
                .fetch_all(&pool)
                .await
                {
                    Ok(rows) => {
                        for (ts, id, id_str, order_id, coin, status, tx_hash) in rows {
                            payment_cursor = (ts, id);
                            hub.broadcast(AdminFeedEvent {
                                event: "payment",
                                data: serde_json::json!({"id": id_str, "order_id": order_id, "coin": coin, "status": status, "tx_hash": tx_hash, "ts": ts.to_rfc3339()}).to_string(),
                            });
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, feed = "payments", "admin feed: diff query failed; live feed degraded");
                    }
                }

                // ── Refunds ────────────────────────────────────────
                match sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, Uuid, String, String, String, String)>(
                    r"SELECT updated_at, id, id::text AS id_text, order_id::text AS order_id_text, status::text, amount::text
                         FROM refunds
                        WHERE (updated_at, id) > ($1, $2)
                        ORDER BY updated_at ASC, id ASC
                        LIMIT 25",
                )
                .bind(refund_cursor.0)
                .bind(refund_cursor.1)
                .fetch_all(&pool)
                .await
                {
                    Ok(rows) => {
                        for (ts, id, id_str, order_id, status, amount) in rows {
                            refund_cursor = (ts, id);
                            hub.broadcast(AdminFeedEvent {
                                event: "refund",
                                data: serde_json::json!({"id": id_str, "order_id": order_id, "status": status, "amount": amount, "ts": ts.to_rfc3339()}).to_string(),
                            });
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, feed = "refunds", "admin feed: diff query failed; live feed degraded");
                    }
                }

                // ── Alerts ─────────────────────────────────────────
                match sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, Uuid, String, String)>(
                    r"SELECT sent_at, id, rule_id::text, rule_name
                         FROM alert_history
                        WHERE (sent_at, id) > ($1, $2)
                        ORDER BY sent_at ASC, id ASC
                        LIMIT 10",
                )
                .bind(alert_cursor.0)
                .bind(alert_cursor.1)
                .fetch_all(&pool)
                .await
                {
                    Ok(rows) => {
                        for (ts, id, rule_id, rule_name) in rows {
                            alert_cursor = (ts, id);
                            hub.broadcast(AdminFeedEvent {
                                event: "alert",
                                data: serde_json::json!({"rule_id": rule_id, "rule_name": rule_name, "ts": ts.to_rfc3339()}).to_string(),
                            });
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, feed = "alerts", "admin feed: diff query failed; live feed degraded");
                    }
                }
            }
            _ = ticker_tick.tick() => {
                // ── Ticker snapshot (single round-trip) ────────────
                // Revenue basis mirrors AnalyticsRepo::PAID_STATUSES_SQL
                // (realized revenue, `created_at` basis) so the ticker and
                // the dashboard summary cannot disagree.
                match sqlx::query_as::<_, (rust_decimal::Decimal, i64, i64, i64, i64, i64)>(
                    format!(r"SELECT
                             COALESCE((SELECT SUM(total) FROM orders WHERE status IN {} AND created_at >= date_trunc('day', now())), 0),
                             (SELECT COUNT(*) FROM orders WHERE created_at >= date_trunc('day', now())),
                             (SELECT COUNT(*) FROM orders WHERE status = 'pending_payment'),
                             (SELECT COUNT(*) FROM alert_history WHERE sent_at > now() - INTERVAL '1 hour'),
                             (SELECT COUNT(*) FROM email_log WHERE status = 'failed' AND sent_at > now() - INTERVAL '1 hour'),
                             (SELECT COUNT(*) FROM refunds WHERE status IN ('pending','approved'))",
                             ecom_db::repositories::analytics_repo::PAID_STATUSES_SQL,
                         ).as_str(),
                )
                .fetch_one(&pool)
                .await
                {
                    Ok((revenue_today, orders_today, pending_payments, unacked_alerts, failed_emails_1h, open_refunds)) => {
                        hub.broadcast(AdminFeedEvent {
                            event: "ticker",
                            data: serde_json::json!({
                                "revenue_today": revenue_today,
                                "orders_today": orders_today,
                                "pending_payments": pending_payments,
                                "alerts_1h": unacked_alerts,
                                "failed_emails_1h": failed_emails_1h,
                                "open_refunds": open_refunds,
                                "ts": chrono::Utc::now().to_rfc3339(),
                            })
                            .to_string(),
                        });
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, feed = "ticker", "admin feed: ticker snapshot query failed");
                    }
                }
            }
        }
    }
}

/// One-shot 60s warm-start replay for a freshly connected admin (emits the
/// same event shapes as the live hub; bounded by the per-feed LIMITs).
#[must_use]
pub async fn warm_start_events(pool: &PgPool) -> Vec<AdminFeedEvent> {
    let boot = chrono::Utc::now() - chrono::Duration::seconds(60);
    let mut out = Vec::new();

    match sqlx::query_as::<_, (Uuid, String, String, String, String)>(
        r"SELECT id, id::text AS id_text, order_number, status::text, total::text
             FROM orders
            WHERE updated_at > $1
            ORDER BY updated_at ASC
            LIMIT 25",
    )
    .bind(boot)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for (_id, id_str, order_number, status, total) in rows {
                out.push(AdminFeedEvent {
                    event: "order",
                    data: serde_json::json!({"id": id_str, "order_number": order_number, "status": status, "total": total, "ts": chrono::Utc::now().to_rfc3339()}).to_string(),
                });
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, feed = "warm_start", "admin feed: warm-start replay query failed");
        }
    }
    out
}
