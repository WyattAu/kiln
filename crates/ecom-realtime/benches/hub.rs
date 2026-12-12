//! Criterion benches for the ecom-realtime fan-out hot path (MS-2/MS-5).
//!
//! Measured paths: [`Hub::publish`] fan-out to N subscribers, event JSON
//! serialization (the WS/SSE send path), and the subscribe → publish →
//! drop lifecycle. Fixtures are deterministic and in-memory: no RNG, no
//! network, no Redis bridge.

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use ecom_realtime::{Event, Hub};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

fn runtime() -> Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("current-thread runtime")
}

/// Deterministic JSON payload of roughly `bytes` bytes.
fn payload(bytes: usize) -> Value {
    json!({ "blob": "x".repeat(bytes) })
}

/// Publish cost scales with the subscriber count: each receiver gets a
/// cloned event. Receivers are drained every iteration so the broadcast
/// ring never lags (lagged sends skip the clone and would understate).
fn hub_publish_fanout(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("hub_publish_fanout");
    for subscribers in [1_usize, 8, 64] {
        group.bench_with_input(
            BenchmarkId::from_parameter(subscribers),
            &subscribers,
            |b, &subscribers| {
                let hub = Hub::with_capacity(4096);
                let mut receivers: Vec<_> = rt.block_on(async {
                    let mut receivers = Vec::with_capacity(subscribers);
                    for _ in 0..subscribers {
                        receivers.push(hub.subscribe("order:42").await);
                    }
                    receivers
                });
                let payload = payload(128);
                b.iter(|| {
                    rt.block_on(async {
                        black_box(hub.publish("order:42", "order.paid", payload.clone()).await);
                        for rx in &mut receivers {
                            while rx.try_recv().is_ok() {}
                        }
                    });
                });
            },
        );
    }
    group.finish();
}

/// Serialization is the per-event cost on the WS/SSE send path.
fn event_serialize(c: &mut Criterion) {
    let mut group = c.benchmark_group("event_serialize");
    for bytes in [64_usize, 4 * 1024, 64 * 1024] {
        let event = Event {
            topic: "order:42".to_string(),
            kind: "order.updated".to_string(),
            payload: payload(bytes),
            ts: 1_700_000_000_000,
        };
        group.bench_with_input(BenchmarkId::from_parameter(bytes), &event, |b, event| {
            b.iter(|| serde_json::to_vec(black_box(event)).expect("serialize event"));
        });
    }
    group.finish();
}

/// Connection lifecycle: subscribe, one message, drop, topic cleanup.
fn hub_subscribe_lifecycle(c: &mut Criterion) {
    let rt = runtime();
    let hub = Hub::new();
    c.bench_function("hub_subscribe_publish_unsubscribe", |b| {
        b.iter(|| {
            rt.block_on(async {
                let mut rx = hub.subscribe("order:42").await;
                black_box(
                    hub.publish_local("order:42", "order.paid", json!({ "status": "paid" }))
                        .await,
                );
                black_box(rx.recv().await.expect("event delivered"));
                drop(rx);
                hub.unsubscribe("order:42").await;
            });
        });
    });
}

criterion_group!(
    benches,
    hub_publish_fanout,
    event_serialize,
    hub_subscribe_lifecycle
);
criterion_main!(benches);
