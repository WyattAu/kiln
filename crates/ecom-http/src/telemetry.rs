//! OpenTelemetry tracing setup.
//!
//! Configures distributed tracing with OTLP export to a collector
//! (Tempo, Jaeger, or any OTLP-compatible backend).
//!
//! Set `OTEL_EXPORTER_OTLP_ENDPOINT` to enable. If unset, tracing
//! still works via the standard `tracing` crate — just not exported.

#![allow(clippy::missing_panics_doc, clippy::items_after_statements)]

/// Build and initialize telemetry via `otelkit`.
///
/// Returns a [`TelemetryGuard`] that must be held alive for the app lifetime.
/// Call `shutdown_tracing()` on exit.
///
/// If `OTEL_EXPORTER_OTLP_ENDPOINT` is not set, returns `None`.
pub fn init_telemetry(service_name: &str, service_version: &str) -> Option<otelkit::TelemetryGuard> {
    let endpoint = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok()?;

    tracing::info!(
        endpoint = %endpoint,
        service = service_name,
        "Initialising OpenTelemetry OTLP tracing"
    );

    let log_level =
        std::env::var("OTEL_LOG_LEVEL").unwrap_or_else(|_| "info".to_string());

    let config = otelkit::TelemetryConfig::default()
        .service_name(service_name)
        .service_version(service_version)
        .otlp_endpoint(endpoint)
        .log_level(log_level);

    match otelkit::init(config) {
        Ok(guard) => Some(guard),
        Err(e) => {
            tracing::warn!(error = ?e, "Failed to initialise otelkit, falling back to fmt-only");
            None
        }
    }
}

/// Gracefully shut down the telemetry guard (flush pending spans).
pub fn shutdown_tracing(guard: Option<otelkit::TelemetryGuard>) {
    drop(guard);
    tracing::info!("Telemetry guard dropped");
}
