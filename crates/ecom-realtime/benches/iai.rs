//! Instruction-count gate for the realtime fan-out hot path (measurement
//! standard MS-5, audit 2026-12-09 wave 2).
//!
//! One benchmark: `publish_fanout_64` - [`Hub::publish`] to 64 subscribed
//! receivers, each drained every iteration so the broadcast ring never lags
//! (a lagged send skips the clone and would understate the fan-out). This
//! is the same shape the criterion suite (`benches/hub.rs`,
//! `hub_publish_fanout/64`) measures in wall-clock; the hub, receivers and
//! payload are built in `setup`, so the instruction count covers exactly
//! one publish + drain, not the fixture.
//!
//! Baseline: 30264 Ir, measured 2026-12-13 on the L3 workstation
//! with `CARGO_TARGET_DIR=$HOME/.cache/cargo-target-l3 cargo bench --bench
//! iai`. Instruction counts are a counter-class measurement (MS-3): they
//! are deterministic for a given binary, unlike the wall-clock numbers.
//!
//! iai-callgrind 0.16 expresses limits as regression deltas against a
//! saved baseline (under the target dir), not as absolute numbers, so the
//! documented Ir above is the committed baseline and the bench config
//! additionally asserts a 10% Ir soft limit for runs that do have a saved
//! baseline. A bench that silently runs zero benchmarks is a failing gate,
//! not a passing one: the run must print the instruction count. The
//! workspace's `[profile.bench]` keeps symbols (`strip = false`) because a
//! stripped binary makes callgrind report 0 instructions - the exact
//! silently-passing gate this rule exists to prevent.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;

use ecom_realtime::{Event, Hub};
use iai_callgrind::{
    Callgrind, EventKind, LibraryBenchmarkConfig, library_benchmark, library_benchmark_group, main,
};
use serde_json::{Value, json};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::broadcast;

/// Fan-out width: the criterion suite's largest subscriber count.
const SUBSCRIBERS: usize = 64;

/// Everything the measured region needs, built once in `setup`.
struct Fixture {
    rt: Runtime,
    hub: Hub,
    receivers: Vec<broadcast::Receiver<Event>>,
    payload: Value,
}

/// Deterministic JSON payload of roughly 128 bytes (same fixture as the
/// criterion fan-out bench).
fn setup_fanout() -> Fixture {
    let rt = Builder::new_current_thread()
        .build()
        .expect("current-thread runtime");
    let hub = Hub::with_capacity(4096);
    let receivers = rt.block_on(async {
        let mut receivers = Vec::with_capacity(SUBSCRIBERS);
        for _ in 0..SUBSCRIBERS {
            receivers.push(hub.subscribe("order:42").await);
        }
        receivers
    });
    Fixture {
        rt,
        hub,
        receivers,
        payload: json!({ "blob": "x".repeat(128) }),
    }
}

#[library_benchmark(config = LibraryBenchmarkConfig::default()
    .tool(Callgrind::default().soft_limits([(EventKind::Ir, 10f64)]))
)]
#[bench::fanout_64(setup = setup_fanout)]
fn publish_fanout_64(fixture: Fixture) {
    let Fixture {
        rt,
        hub,
        mut receivers,
        payload,
    } = fixture;
    rt.block_on(async {
        black_box(hub.publish("order:42", "order.paid", payload).await);
        for rx in &mut receivers {
            while rx.try_recv().is_ok() {}
        }
    });
}

library_benchmark_group!(
    name = bench_hub;
    benchmarks = publish_fanout_64
);

main!(library_benchmark_groups = bench_hub);
