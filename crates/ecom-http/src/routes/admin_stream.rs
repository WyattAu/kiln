//! Admin terminal SSE stream: a multiplexed, poll-diffed event bus powering
//! the Bloomberg-style shell (ticker tape, blotter live updates, status bar).
//!
//! Design: one SSE connection per admin client; a single 5s poll loop diffs
//! the newest rows across orders / payments / refunds / alerts and emits
//! only changes, plus a `ticker` snapshot every 15s and `heartbeat` pings.
//! Simple, DB-backed (no Redis pubsub dependency) and bounded — the client
//! drops events for pages it isn't viewing.

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::Stream;
use serde_json::json;
use tokio::time::interval;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

/// `GET /api/v1/admin/stream` — admin terminal event bus (SSE).
///
/// Event types emitted:
/// - `order`      — new/updated order (diffed on `updated_at`)
/// - `payment`    — crypto payment state change
/// - `refund`     — refund lifecycle change
/// - `alert`      — new `alert_history` rows
/// - `ticker`     — 15s stats snapshot (revenue today, orders today, pending…)
/// - `heartbeat`  — connection keepalive piggybacking worker liveness
#[allow(clippy::too_many_lines)]
pub async fn admin_stream(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let pool = state.pool().clone();

    let stream = async_stream::stream! {
        let mut tick = interval(Duration::from_secs(5));
        let mut ticker_tick = interval(Duration::from_secs(15));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Skip the immediate first tick of ticker (fires on first poll below).
        ticker_tick.tick().await;

        // Diff cursors: highest `updated_at`/`created_at` seen per feed.
        // Initialize cursors to "now minus 60s" so a fresh connect replays the
        // last minute of activity (blotter warm start) without flooding.
        let boot = chrono::Utc::now() - chrono::Duration::seconds(60);
        let mut order_cursor: Option<chrono::DateTime<chrono::Utc>> = Some(boot);
        let mut payment_cursor: Option<chrono::DateTime<chrono::Utc>> = Some(boot);
        let mut refund_cursor: Option<chrono::DateTime<chrono::Utc>> = Some(boot);
        let mut alert_cursor: Option<chrono::DateTime<chrono::Utc>> = Some(boot);

        loop {
            tokio::select! {
                _ = tick.tick() => {
                    // ── Orders ─────────────────────────────────────────
                    if let Ok(rows) = sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, String, String, String, String)>(
                        r"SELECT `updated_at`, id::text, order_number, status::text, total::text
                             FROM orders
                            WHERE `updated_at` > $1
                            ORDER BY `updated_at` ASC LIMIT 25",
                    )
                    .bind(order_cursor)
                    .fetch_all(&pool)
                    .await
                    {
                        for (ts, id, order_number, status, total) in rows {
                            order_cursor = Some(ts);
                            yield Ok(Event::default().event("order").data(
                                json!({"id": id, "order_number": order_number, "status": status, "total": total, "ts": ts.to_rfc3339()}).to_string(),
                            ));
                        }
                    }

                    // ── Crypto payments ────────────────────────────────
                    if let Ok(rows) = sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, String, String, String, String, Option<String>)>(
                        r"SELECT `updated_at`, id::text, order_id::text, coin::text, status::text, tx_hash
                             FROM payments
                            WHERE `updated_at` > $1
                            ORDER BY `updated_at` ASC LIMIT 25",
                    )
                    .bind(payment_cursor)
                    .fetch_all(&pool)
                    .await
                    {
                        for (ts, id, order_id, coin, status, tx_hash) in rows {
                            payment_cursor = Some(ts);
                            yield Ok(Event::default().event("payment").data(
                                json!({"id": id, "order_id": order_id, "coin": coin, "status": status, "tx_hash": tx_hash, "ts": ts.to_rfc3339()}).to_string(),
                            ));
                        }
                    }

                    // ── Refunds ────────────────────────────────────────
                    if let Ok(rows) = sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, String, String, String, String)>(
                        r"SELECT `updated_at`, id::text, order_id::text, status, amount::text
                             FROM refunds
                            WHERE `updated_at` > $1
                            ORDER BY `updated_at` ASC LIMIT 25",
                    )
                    .bind(refund_cursor)
                    .fetch_all(&pool)
                    .await
                    {
                        for (ts, id, order_id, status, amount) in rows {
                            refund_cursor = Some(ts);
                            yield Ok(Event::default().event("refund").data(
                                json!({"id": id, "order_id": order_id, "status": status, "amount": amount, "ts": ts.to_rfc3339()}).to_string(),
                            ));
                        }
                    }

                    // ── Alerts ─────────────────────────────────────────
                    if let Ok(rows) = sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, String, String)>(
                        r"SELECT `sent_at`, rule_id::text, rule_name
                             FROM alert_history
                            WHERE `sent_at` > $1
                            ORDER BY `sent_at` ASC LIMIT 10",
                    )
                    .bind(alert_cursor)
                    .fetch_all(&pool)
                    .await
                    {
                        for (ts, rule_id, rule_name) in rows {
                            alert_cursor = Some(ts);
                            yield Ok(Event::default().event("alert").data(
                                json!({"rule_id": rule_id, "rule_name": rule_name, "ts": ts.to_rfc3339()}).to_string(),
                            ));
                        }
                    }
                }
                _ = ticker_tick.tick() => {
                    // ── Ticker snapshot (single round-trip) ────────────
                    if let Ok((revenue_today, orders_today, pending_payments, unacked_alerts, failed_emails_1h, open_refunds)) =
                        sqlx::query_as::<_, (rust_decimal::Decimal, i64, i64, i64, i64, i64)>(
                            r"SELECT
                                 COALESCE((SELECT SUM(total) FROM orders WHERE status IN ('paid','processing','shipped','delivered') AND `updated_at` >= date_trunc('day', now())), 0),
                                 (SELECT COUNT(*) FROM orders WHERE `created_at` >= date_trunc('day', now())),
                                 (SELECT COUNT(*) FROM orders WHERE status = 'pending_payment'),
                                 (SELECT COUNT(*) FROM alert_history WHERE `sent_at` > now() - INTERVAL '1 hour'),
                                 (SELECT COUNT(*) FROM email_log WHERE status = 'failed' AND `created_at` > now() - INTERVAL '1 hour'),
                                 (SELECT COUNT(*) FROM refunds WHERE status IN ('pending','approved'))",
                        )
                        .fetch_one(&pool)
                        .await
                    {
                        yield Ok(Event::default().event("ticker").data(
                            json!({
                                "revenue_today": revenue_today,
                                "orders_today": orders_today,
                                "pending_payments": pending_payments,
                                "alerts_1h": unacked_alerts,
                                "failed_emails_1h": failed_emails_1h,
                                "open_refunds": open_refunds,
                                "ts": chrono::Utc::now().to_rfc3339(),
                            })
                            .to_string(),
                        ));
                    }
                }
            }
        }
    };

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("hb"),
    )
}
