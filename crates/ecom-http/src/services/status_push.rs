//! Web Push send pipeline + order/run trigger helper.
//!
//! `send_to_subs` encrypts the payload and POSTs to every subscription,
//! pruning dead endpoints (410/404). `queue_status_push` resolves owners
//! (order → customer subs; new runnable locker order → eligible rider
//! subs with a per-rider cooldown) and fire-and-forgets the sends.
//! Failures are warn-only: push is a best-effort channel next to email.

use uuid::Uuid;
use web_push::{
    ContentEncoding, IsahcWebPushClient, SubscriptionInfo, VapidSignatureBuilder, WebPushClient,
    WebPushMessageBuilder,
};

/// Send one notification object to many subscriptions.
///
/// Returns `(sent, pruned_endpoints)`. Never fails the caller.
pub async fn send_to_subs(
    subs: &[(String, String, String)],
    title: &str,
    body: &str,
    url: &str,
) -> (usize, Vec<String>) {
    send_to_subs_rich(subs, title, body, url, None).await
}

/// Rich variant (Wave F7): `extra` fields are merged into the payload —
/// `tag` (dedup/renotify), `actions`, `requireInteraction`.
#[allow(clippy::too_many_arguments)]
pub async fn send_to_subs_rich(
    subs: &[(String, String, String)],
    title: &str,
    body: &str,
    url: &str,
    extra: Option<serde_json::Value>,
) -> (usize, Vec<String>) {
    let Ok(private_key) = std::env::var("VAPID_PRIVATE_KEY") else {
        tracing::warn!("VAPID_PRIVATE_KEY not set — push disabled, dropping notification");
        return (0, Vec::new());
    };
    // Neutral RFC 8292 subject fallback (`invalid` TLD, RFC 2606) — brands
    // set VAPID_SUBJECT to their own mailto:/https: contact.
    let subject =
        std::env::var("VAPID_SUBJECT").unwrap_or_else(|_| "mailto:webpush@invalid".into());

    let mut payload_value = serde_json::json!({
        "title": title,
        "body": body,
        "url": url,
    });
    if let Some(extra) = extra
        && let (Some(obj), Some(extra_obj)) = (payload_value.as_object_mut(), extra.as_object())
    {
        for (k, v) in extra_obj {
            obj.insert(k.clone(), v.clone());
        }
    }
    let payload = payload_value.to_string();

    let Ok(client) = IsahcWebPushClient::new() else {
        tracing::warn!("push client init failed — dropping notification");
        return (0, Vec::new());
    };

    let mut sent = 0usize;
    let mut pruned = Vec::new();
    for (endpoint, p256dh, auth) in subs {
        let sub = SubscriptionInfo::new(endpoint.clone(), p256dh.clone(), auth.clone());
        let mut sig_builder = match VapidSignatureBuilder::from_base64(&private_key, &sub) {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "VAPID key invalid");
                continue;
            }
        };
        sig_builder.add_claim("sub", subject.clone());
        let sig = match sig_builder.build() {
            Ok(sig) => sig,
            Err(e) => {
                tracing::warn!(error = %e, "VAPID signature build failed");
                continue;
            }
        };
        let mut builder = WebPushMessageBuilder::new(&sub);
        builder.set_payload(ContentEncoding::AesGcm, payload.as_bytes());
        builder.set_vapid_signature(sig);
        builder.set_ttl(24 * 3600);
        let message = match builder.build() {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(error = %e, "push message build failed");
                continue;
            }
        };
        match client.send(message).await {
            Ok(()) => sent += 1,
            Err(e) => {
                // web-push surfaces endpoint-gone as an error — prune.
                let msg = e.to_string();
                if msg.contains("410") || msg.contains("404") || msg.contains("Gone") {
                    pruned.push(endpoint.clone());
                } else {
                    tracing::warn!(error = %e, "push send failed");
                }
            }
        }
    }
    (sent, pruned)
}

/// A push target resolved for one order transition.
pub struct PushTargets {
    pub order_number: String,
    pub customer_subs: Vec<(String, String, String)>,
    pub rider_subs: Vec<(String, String, String)>,
    pub prune: Vec<String>,
}

/// Best-effort status push for an order transition.
///
/// Resolves the customer subscriptions for the order's owner and — for
/// newly-runnable locker orders — the active rider subscriptions.
/// Fire-and-forget: callers `tokio::spawn` this; failures are warn-only.
pub async fn queue_status_push(
    pool: sqlx::PgPool,
    public_base_url: String,
    order_id: Uuid,
    new_status: String,
) {
    let notify = async move {
        let order: Option<(String, Option<Uuid>, String, Option<String>)> = sqlx::query_as(
            "SELECT order_number, user_id, fulfilment_method, status::text FROM orders WHERE id = $1",
        )
        .bind(order_id)
        .fetch_optional(&pool)
        .await
        .ok()
        .flatten();
        let Some((number, user_id, fulfilment, _)) = order else {
            return;
        };
        let repo = ecom_db::repositories::push_repo::PushSubscriptionRepo::new(pool.clone());

        let (title, body_text, url) =
            status_copy(&number, &fulfilment, &new_status, &public_base_url);
        let Some(title) = title else {
            return; // no pushable message for this transition
        };

        // Customer legs.
        if let Some(uid) = user_id
            && let Ok(subs) = repo.for_user(uid).await
        {
            let triples: Vec<(String, String, String)> = subs
                .into_iter()
                .map(|s| (s.endpoint, s.p256dh, s.auth))
                .collect();
            let extra = serde_json::json!({
                "tag": format!("order-{order_id}"),
                "renotify": true,
                "actions": [{ "action": "track", "title": "Track order" }],
                "requireInteraction": new_status == "ready_for_collection",
            });
            let (sent, pruned) =
                send_to_subs_rich(&triples, &title, &body_text, &url, Some(extra)).await;
            for endpoint in pruned {
                let _ = repo.unsubscribe(&endpoint).await;
            }
            if sent > 0 {
                tracing::info!(order = %number, sent, "status push delivered");
            }
        }

        // Courier leg: newly-runnable locker orders → active rider subs.
        if fulfilment.as_str() == "locker" && matches!(new_status.as_str(), "paid" | "processing") {
            match repo.active_rider_subs().await {
                Ok(subs) => {
                    let triples: Vec<(String, String, String)> = subs
                        .into_iter()
                        .map(|s| (s.endpoint, s.p256dh, s.auth))
                        .collect();
                    let run_title = "New delivery run available".to_string();
                    let run_body = format!("Order {number} needs a courier run.");
                    let run_url = format!("{public_base_url}/courier");
                    let (sent, pruned) =
                        send_to_subs(&triples, &run_title, &run_body, &run_url).await;
                    for endpoint in pruned {
                        let _ = repo.unsubscribe(&endpoint).await;
                    }
                    if sent > 0 {
                        tracing::info!(order = %number, sent, "run-offer push delivered");
                    }
                }
                Err(e) => tracing::warn!(error = %e, "rider subs lookup failed"),
            }
        }
    };
    notify.await;
}

fn status_copy(
    number: &str,
    fulfilment: &str,
    new_status: &str,
    base: &str,
) -> (Option<String>, String, String) {
    match (fulfilment, new_status) {
        (_, "ready_for_collection") => (
            Some(format!("Order {number} is ready")),
            "Your pickup code is on its way — collect soon.".into(),
            format!("{base}/app/orders/"),
        ),
        (_, "collected") => (
            Some(format!("Order {number} collected")),
            "Enjoy! Tap to rate your experience.".into(),
            format!("{base}/app/orders/"),
        ),
        (_, "paid") => (
            Some(format!("Order {number} confirmed")),
            "The kitchen has your order.".into(),
            format!("{base}/app/orders/"),
        ),
        _ => (None, String::new(), String::new()),
    }
}
