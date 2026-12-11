//! OpenTelemetry tracing setup.
//!
//! Configures distributed tracing with OTLP export to a collector
//! (Tempo, Jaeger, or any OTLP-compatible backend).
//!
//! Set `OTEL_EXPORTER_OTLP_ENDPOINT` to enable. If unset, tracing
//! still works via the standard `tracing` crate — just not exported.

#![allow(deprecated, clippy::missing_panics_doc, clippy::items_after_statements)]

use opentelemetry::KeyValue;
use opentelemetry_otlp::{Protocol, WithExportConfig};
use opentelemetry_sdk::{
    Resource,
    runtime::Tokio,
    trace::{BatchConfig, TracerProvider},
};
use opentelemetry_semantic_conventions as semconv;
use tracing_opentelemetry::layer;
use tracing_subscriber::registry::LookupSpan;

/// Build an OpenTelemetry OTLP layer if an endpoint is configured.
///
/// Returns `(layer, provider)` so the caller can:
/// 1. Compose the layer into a tracing subscriber with `.with(layer)`
/// 2. Hold the provider alive for the app lifetime
/// 3. Call `shutdown_tracing(provider)` on exit
///
/// If `OTEL_EXPORTER_OTLP_ENDPOINT` is not set, returns `None`.
///
/// # Panics
///
/// Panics if the OTLP exporter cannot be built (e.g. invalid TLS config).
/// This only triggers when `OTEL_EXPORTER_OTLP_ENDPOINT` is set.
pub fn build_otel_layer<S>(
    service_name: &str,
    service_version: &str,
) -> Option<(
    tracing_opentelemetry::OpenTelemetryLayer<S, opentelemetry_sdk::trace::Tracer>,
    TracerProvider,
)>
where
    S: tracing::Subscriber + for<'span> LookupSpan<'span>,
{
    let endpoint = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok()?;

    tracing::info!(
        endpoint = %endpoint,
        service = service_name,
        "Initialising OpenTelemetry OTLP tracing"
    );

    let resource = Resource::new([
        KeyValue::new(semconv::resource::SERVICE_NAME, service_name.to_string()),
        KeyValue::new(
            semconv::resource::SERVICE_VERSION,
            service_version.to_string(),
        ),
    ]);

    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_tonic()
        .with_endpoint(&endpoint)
        .with_protocol(Protocol::Grpc)
        .build()
        .expect("Failed to build OTLP span exporter");

    let batch = opentelemetry_sdk::trace::BatchSpanProcessor::builder(exporter, Tokio)
        .with_batch_config(BatchConfig::default())
        .build();

    let provider = TracerProvider::builder()
        .with_span_processor(batch)
        .with_resource(resource)
        .build();

    use opentelemetry::trace::TracerProvider as _;
    let tracer = provider.tracer(service_name.to_string());
    let otel_layer = layer().with_tracer(tracer);

    Some((otel_layer, provider))
}

/// Gracefully shut down the tracer provider (flush pending spans).
pub fn shutdown_tracing(provider: Option<TracerProvider>) {
    if let Some(provider) = provider {
        tracing::info!("Shutting down OpenTelemetry tracer provider");
        if let Err(e) = provider.shutdown() {
            tracing::warn!(error = ?e, "Error shutting down tracer provider");
        }
    }
}

/// Initialize Sentry error reporting from a DSN.
///
/// Brand binaries call this once at startup and hold the returned guard
/// for the process lifetime (dropping it flushes the event queue).
/// Empty DSN → no-op returning `None`, so local/dev boots stay quiet.
/// Previously the `sentry_dsn` config field was wired nowhere — panics
/// and handler errors went to logs/OTel only.
#[must_use]
pub fn init_sentry(dsn: &str) -> Option<sentry::ClientInitGuard> {
    if dsn.trim().is_empty() {
        return None;
    }
    let guard = sentry::init((
        dsn,
        sentry::ClientOptions {
            release: sentry::release_name!(),
            traces_sample_rate: 0.0,
            ..Default::default()
        },
    ));
    tracing::info!("Sentry error reporting initialized");
    Some(guard)
}
