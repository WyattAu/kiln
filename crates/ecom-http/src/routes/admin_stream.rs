//! Admin terminal SSE stream: a multiplexed event bus powering the
//! Bloomberg-style shell (ticker tape, blotter live updates, status bar).
//!
//! Design: the heavy lifting lives in [`crate::admin_feed`] — ONE poller
//! task diffs orders/payments/refunds/alerts and broadcasts to a hub; each
//! admin connection is a cheap subscriber plus a one-shot 60s warm-start
//! replay. Wire contract unchanged: `order`, `payment`, `refund`, `alert`,
//! `ticker` (+ `hb` keepalive at the transport layer).

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::Stream;
use sqlx::postgres::PgPool;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

/// One-shot 60s warm-start replay (blotter fill on connect). Bounded by the
/// per-feed LIMITs; overlaps the live hub by at most one poll tick, which a
/// status display tolerates.
async fn warm_start(pool: &PgPool) -> Vec<crate::admin_feed::AdminFeedEvent> {
    crate::admin_feed::warm_start_events(pool).await
}

/// `GET /api/v1/admin/stream` — admin terminal event bus (SSE).
///
/// Event types emitted (unchanged wire contract):
/// - `order`      — new/updated order (diffed on `updated_at`)
/// - `payment`    — crypto payment state change
/// - `refund`     — refund lifecycle change
/// - `alert`      — new `alert_history` rows
/// - `ticker`     — 15s stats snapshot (revenue today, orders today, pending…)
/// - `heartbeat`  — connection keepalive piggybacking worker liveness
pub async fn admin_stream(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let pool = state.pool().clone();
    let mut rx = state.admin_feed_hub().subscribe();

    let stream = async_stream::stream! {
        // Warm start: replay the last minute once, then live events.
        for event in warm_start(&pool).await {
            yield Ok(Event::default().event(event.event).data(event.data));
        }

        loop {
            match rx.recv().await {
                Ok(event) => {
                    yield Ok(Event::default().event(event.event).data(event.data));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    // Bounded buffer overflow under burst — the blotter is a
                    // status display; log and keep streaming live events.
                    tracing::warn!(skipped, "admin feed subscriber lagged; events dropped");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    // Hub lives for the process lifetime; this is shutdown.
                    break;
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
