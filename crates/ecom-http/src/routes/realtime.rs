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

/// Handle the WebSocket upgrade.
///
/// # Errors
///
/// - [`CoreError::BadRequest`] when the topic is missing/oversized;
/// - [`CoreError::NotFound`] when no hub is installed in this app.
pub async fn realtime_ws(
    State(state): State<AppState>,
    Query(params): Query<WsParams>,
    ws: WebSocketUpgrade,
) -> Result<Response, CoreError> {
    let topic = params.topic.trim().to_string();
    if topic.is_empty() || topic.len() > MAX_TOPIC_LEN {
        return Err(CoreError::BadRequest(format!(
            "topic must be 1..={MAX_TOPIC_LEN} characters"
        )));
    }
    let Some(hub) = state.realtime_hub().cloned() else {
        return Err(CoreError::NotFound("realtime hub not installed".into()));
    };
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, hub, topic)))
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

    // Inbound: drain until the client closes (we define no client→server
    // frames yet; Ping/Pong are handled by axum automatically).
    while let Some(Ok(msg)) = receiver.next().await {
        if matches!(msg, Message::Close(_)) {
            break;
        }
    }
    send_task.abort();
    tracing::debug!(topic, "realtime ws closed");
}
