//! WebSocket realtime endpoint (feature `realtime`).
//!
//! `GET /api/v1/realtime/ws?topic=order:{id}` — upgrades to a
//! WebSocket and forwards hub events for the requested topic as JSON
//! text frames. Clients reconcile state on reconnect/lag by re-fetching
//! the resource (broadcast UI model — see `ecom-realtime` docs).
//!
//! Deliberately single-topic per socket: browser/mobile clients track a
//! handful of resources; a multi-topic subscribe protocol can layer
//! later without breaking this contract.
//!
//! With the feature off, this module compiles to nothing and the route
//! is not registered (see `routes/mod.rs`).

#![cfg(feature = "realtime")]

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::Response;
use serde::Deserialize;
use tokio::sync::broadcast::error::RecvError;

use crate::state::AppState;
use ecom_core::CoreError;

/// Connection query parameters.
#[derive(Debug, Deserialize)]
pub struct WsParams {
    /// Topic to subscribe to (e.g. `order:42`, `dispatch:board:1`).
    pub topic: String,
}

/// Topic length bound — topics are resource keys, not arbitrary data.
const MAX_TOPIC_LEN: usize = 256;

/// Process-wide live WS connection cap. Each socket is a long-lived task
/// with a hub subscription; unbounded upgrades (a page with a reconnect
/// loop) would otherwise OOM the replica.
///
/// `MAX_WS_CONNECTIONS` env-tunable.
static LIVE_WS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const DEFAULT_MAX_WS_CONNECTIONS: usize = 256;

fn max_ws_connections() -> usize {
    static MAX: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *MAX.get_or_init(|| {
        std::env::var("MAX_WS_CONNECTIONS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(DEFAULT_MAX_WS_CONNECTIONS)
    })
}

/// Parse the comma-separated CORS allow-list into WS origin entries.
fn ws_allowed_origins(config: &crate::config::Config) -> Vec<String> {
    config
        .cors_origins
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Handle the WebSocket upgrade.
///
/// Guards, in order: CSWSH origin allow-list (from `CORS_ORIGINS` —
/// empty list keeps the documented allow-all default), then the
/// process-wide live-connection cap. Both reject before `on_upgrade`.
///
/// # Errors
///
/// - [`CoreError::BadRequest`] when the topic is missing/oversized;
/// - [`CoreError::Forbidden`] when the Origin is not allowed;
/// - [`CoreError::TooManyRequests`](ecom_core::CoreError) variant is not
///   available — cap overflow maps to [`CoreError::Internal`] with a
///   retryable message until the client backs off;
/// - [`CoreError::NotFound`] when no hub is installed in this app.
pub async fn realtime_ws(
    parts: axum::http::request::Parts,
    State(state): State<AppState>,
    Query(params): Query<WsParams>,
    ws: WebSocketUpgrade,
) -> Result<Response, CoreError> {
    let allowed = ws_allowed_origins(state.config());
    if !ws_kit::origin::origin_allowed_in_parts(&parts, &allowed) {
        return Err(CoreError::Forbidden(
            "origin not allowed for websocket upgrade".into(),
        ));
    }
    let topic = params.topic.trim().to_string();
    if topic.is_empty() || topic.len() > MAX_TOPIC_LEN {
        return Err(CoreError::BadRequest(format!(
            "topic must be 1..={MAX_TOPIC_LEN} characters"
        )));
    }
    let Some(hub) = state.realtime_hub().cloned() else {
        return Err(CoreError::NotFound("realtime hub not installed".into()));
    };
    let cap = max_ws_connections();
    let live = LIVE_WS.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    if live > cap {
        LIVE_WS.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        return Err(CoreError::Internal(anyhow::anyhow!(
            "websocket connection cap reached ({cap}) — retry with backoff"
        )));
    }
    Ok(ws.on_upgrade(move |socket| async move {
        handle_socket(socket, hub, topic).await;
        LIVE_WS.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }))
}

async fn handle_socket(socket: WebSocket, hub: std::sync::Arc<ecom_realtime::Hub>, topic: String) {
    use futures::{SinkExt as _, StreamExt as _};

    let (mut sender, mut receiver) = socket.split();
    let mut events = hub.subscribe(&topic).await;

    tracing::debug!(%topic, "realtime ws opened");

    // Outbound: hub events → text frames. Lagged receivers re-fetch
    // state; closed channels end the socket.
    let send_task = tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    let Ok(json) = serde_json::to_string(&event) else {
                        continue;
                    };
                    if sender.send(Message::Text(json.into())).await.is_err() {
                        break;
                    }
                }
                Err(RecvError::Lagged(n)) => {
                    tracing::debug!(n, "realtime ws consumer lagged — client should re-fetch");
                }
                Err(RecvError::Closed) => break,
            }
        }
    });

    while let Some(Ok(msg)) = receiver.next().await {
        if matches!(msg, Message::Close(_)) {
            break;
        }
    }
    send_task.abort();
    hub.unsubscribe(&topic).await;
    tracing::debug!(%topic, "realtime ws closed");
}
