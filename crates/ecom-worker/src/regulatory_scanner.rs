//! Regulatory compliance scanner worker.
//!
//! Daily background worker that checks product CAS numbers against the
//! European Chemicals Agency (ECHA) public substance API and flags any
//! product that appears on the SVHC (Substances of Very High Concern)
//! candidate list or ANNEX XVII restriction list.
//!
//! - Queries the ECHA public substance-search API per CAS number.
//! - On hit, upserts a `regulatory_flags` row via [`ProductRepo`].
//! - API failures are logged and never crash the worker.
//! - A 1-second delay between requests avoids ECHA rate-limiting.

#![allow(clippy::too_many_lines)]

use crate::worker_lock::WorkerLock;
use anyhow::Result;
use ecom_db::repositories::product_repo::ProductRepo;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::time::Duration as StdDuration;
use tokio::time;
use uuid::Uuid;

/// ECHA public substance-search endpoint.
const ECHA_SUBSTANCE_API: &str = "https://echa.europa.eu/information-on-chemicals/registration-dossier/-/substance-browser/api/v1/substance";

/// Delay between ECHA API requests to avoid rate-limiting.
const ECHA_REQUEST_DELAY: StdDuration = StdDuration::from_secs(1);

/// Region tag applied to every flag this worker produces.
const SCAN_REGION: &str = "EU";

/// Configuration for the regulatory scanner worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegulatoryScanConfig {
    /// How often to run (seconds). Default: `86_400` (24h).
    pub interval_secs: u64,
    /// Master switch for the worker. Default: `false`.
    pub enabled: bool,
}

impl Default for RegulatoryScanConfig {
    fn default() -> Self {
        Self {
            interval_secs: 86_400,
            enabled: false,
        }
    }
}

/// Result of an ECHA substance lookup.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EchaFlag {
    /// One of `svhc`, `restriction`, or `authorization`.
    pub regulation_type: String,
    /// Free-form human-readable detail (e.g. the SVHC reason or entry number).
    pub regulation_detail: String,
}

/// The regulatory compliance scanner worker.
#[derive(Clone)]
pub struct RegulatoryScanner {
    pool: PgPool,
    config: RegulatoryScanConfig,
    http: reqwest::Client,

    worker_lock: Option<WorkerLock>,
}

impl RegulatoryScanner {
    /// Create a new scanner.
    #[must_use]
    pub fn new(pool: PgPool, config: RegulatoryScanConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(StdDuration::from_secs(15))
            .user_agent("kp-ecom-regulatory-scanner/1.0")
            .build()
            .unwrap_or_else(|_| {
                reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(10))
                    .connect_timeout(std::time::Duration::from_secs(3))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new())
            });
        Self {
            pool,
            config,
            http,
            worker_lock: None,
        }
    }

    /// Attach a distributed lock so only one instance runs each cycle.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Run the scanner loop. Exits early when `enabled` is `false`.
    pub async fn run(&self) -> Result<()> {
        if !self.config.enabled {
            tracing::info!(
                "Regulatory scanner disabled (REGULATORY_SCAN_ENABLED=false); worker idle"
            );
            return Ok(());
        }

        let mut interval = time::interval(StdDuration::from_secs(self.config.interval_secs));
        tracing::info!(
            interval_secs = self.config.interval_secs,
            "Starting regulatory compliance scanner"
        );

        loop {
            interval.tick().await;
            // Distributed lock: skip cycle if another instance holds the lock
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("regulatory_scanner", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("regulatory_scanner: lock held by another instance, skipping");
                continue;
            }

            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "Regulatory scanner cycle failed");
            }

            if let Some(ref lock) = self.worker_lock {
                lock.release("regulatory_scanner").await;
            }
        }
    }

    /// Execute one scan cycle. Returns the number of flagged products.
    ///
    /// All errors (DB or HTTP) per product are logged and swallowed — the
    /// cycle always returns `Ok` so the loop never dies.
    pub async fn run_cycle(&self) -> Result<usize> {
        let repo = ProductRepo::new(self.pool.clone());
        let products = match repo.list_products_with_cas().await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::error!(error = %e, "Failed to list products with CAS number");
                return Ok(0);
            }
        };

        if products.is_empty() {
            tracing::info!("Regulatory scanner: no products with CAS numbers; nothing to scan");
            return Ok(0);
        }

        tracing::info!(
            count = products.len(),
            "Regulatory scanner: scanning CAS numbers against ECHA"
        );

        let mut flagged = 0usize;
        for (product_id, product_name, cas_opt) in &products {
            let Some(cas_number) = cas_opt.as_ref() else {
                continue;
            };

            match self.scan_cas(*product_id, cas_number).await {
                Ok(Some(flag)) => {
                    tracing::warn!(
                        product_id = %product_id,
                        product_name = %product_name,
                        cas_number = %cas_number,
                        regulation_type = %flag.regulation_type,
                        detail = %flag.regulation_detail,
                        "Regulatory flag raised"
                    );
                    flagged += 1;
                }
                Ok(None) => {
                    // Cleared — record a clean status so the latest scan
                    // timestamp is visible in the table.
                    if let Err(e) = repo
                        .upsert_regulatory_flag(
                            *product_id,
                            cas_number,
                            "none",
                            None,
                            SCAN_REGION,
                            "cleared",
                        )
                        .await
                    {
                        tracing::warn!(
                            product_id = %product_id,
                            error = %e,
                            "Failed to record cleared regulatory status"
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        product_id = %product_id,
                        cas_number = %cas_number,
                        error = %e,
                        "ECHA lookup failed; skipping"
                    );
                }
            }

            // Rate-limit between requests to avoid hammering ECHA.
            time::sleep(ECHA_REQUEST_DELAY).await;
        }

        tracing::info!(
            scanned = products.len(),
            flagged,
            "Regulatory scanner cycle complete"
        );
        Ok(flagged)
    }

    /// Look up one CAS number against ECHA.
    ///
    /// Returns `Ok(Some(flag))` when the substance is SVHC/restricted,
    /// `Ok(None)` when it is clean, and `Err` only on transient
    /// request/parse failures.
    async fn scan_cas(&self, product_id: Uuid, cas_number: &str) -> Result<Option<EchaFlag>> {
        let payload = self.query_echa(cas_number).await?;

        // SVHC candidate list takes priority over ANNEX XVII restrictions.
        if payload.is_svhc {
            let flag = EchaFlag {
                regulation_type: "svhc".to_string(),
                regulation_detail: payload
                    .svhc_reason()
                    .unwrap_or_else(|| "On SVHC candidate list".to_string()),
            };
            self.persist_flag(product_id, cas_number, &flag).await?;
            return Ok(Some(flag));
        }

        if payload.is_restriction {
            let flag = EchaFlag {
                regulation_type: "restriction".to_string(),
                regulation_detail: payload
                    .restriction_detail()
                    .unwrap_or_else(|| "On ANNEX XVII restriction list".to_string()),
            };
            self.persist_flag(product_id, cas_number, &flag).await?;
            return Ok(Some(flag));
        }

        Ok(None)
    }

    /// Persist a flagged result via `upsert_regulatory_flag`.
    async fn persist_flag(
        &self,
        product_id: Uuid,
        cas_number: &str,
        flag: &EchaFlag,
    ) -> Result<()> {
        let repo = ProductRepo::new(self.pool.clone());
        repo.upsert_regulatory_flag(
            product_id,
            cas_number,
            &flag.regulation_type,
            Some(&flag.regulation_detail),
            SCAN_REGION,
            "flagged",
        )
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
        Ok(())
    }

    /// Call the ECHA substance-search endpoint for a CAS number.
    async fn query_echa(&self, cas_number: &str) -> Result<EchaPayload> {
        let response = self
            .http
            .get(ECHA_SUBSTANCE_API)
            .query(&[("casNumber", cas_number)])
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("ECHA request failed: {e}"))?;

        if !response.status().is_success() {
            anyhow::bail!("ECHA returned HTTP {}", response.status());
        }

        let body = response
            .text()
            .await
            .map_err(|e| anyhow::anyhow!("Failed reading ECHA body: {e}"))?;

        // ECHA does not commit to a stable JSON shape across releases, so we
        // parse defensively via serde_json::Value and pull out the fields we
        // care about with string `contains` heuristics as a fallback.
        Ok(EchaPayload::from_body(&body))
    }
}

/// Defensive parsed view of an ECHA substance response.
///
/// ECHA's public substance endpoint returns a JSON document whose shape
/// has historically changed. We avoid a rigid `Deserialize` struct and
/// instead scan the raw body for the canonical SVHC / restriction markers.
#[derive(Debug, Clone)]
struct EchaPayload {
    /// Whether the substance appears on the SVHC candidate list.
    is_svhc: bool,
    /// Whether the substance appears on ANNEX XVII.
    is_restriction: bool,
    /// Best-effort SVHC reason string.
    svhc_reason: String,
    /// Best-effort ANNEX XVII entry identifier.
    restriction_entry: String,
}

impl EchaPayload {
    /// Parse an ECHA response body into a defensive struct.
    fn from_body(body: &str) -> Self {
        // Try structured JSON first; fall back to raw substring heuristics.
        let lower = body.to_ascii_lowercase();

        let is_svhc = lower.contains("svhc")
            || lower.contains("candidate list")
            || lower.contains("substance of very high concern")
            || lower.contains("\"svhc\":true")
            || lower.contains("\"onsvhc\":true")
            || lower.contains("\"on_svhc\":true");

        let is_restriction = lower.contains("annex xvii")
            || lower.contains("restriction list")
            || lower.contains("\"restrictionentry\"")
            || lower.contains("\"restricted\":true")
            || lower.contains("\"onrestriction\":true")
            || lower.contains("\"on_restriction\":true");

        // Attempt to pull a JSON value for the SVHC reason / restriction entry.
        // `map_or_else` keeps clippy's `option_if_let_else` lint quiet and is
        // equally readable for a Result/Option dispatch.
        let (svhc_reason, restriction_entry) = serde_json::from_str::<serde_json::Value>(body)
            .map_or_else(
                |_| {
                    (
                        "On SVHC candidate list".to_string(),
                        "ANNEX XVII restricted".to_string(),
                    )
                },
                |value| {
                    let svhc_reason = value
                        .get("svhcReason")
                        .and_then(|v| v.as_str())
                        .or_else(|| value.get("candidateListReason").and_then(|v| v.as_str()))
                        .unwrap_or("On SVHC candidate list")
                        .to_string();
                    let restriction_entry = value
                        .get("restrictionEntry")
                        .and_then(|v| v.as_str())
                        .or_else(|| value.get("annexXviiEntry").and_then(|v| v.as_str()))
                        .unwrap_or("ANNEX XVII restricted")
                        .to_string();
                    (svhc_reason, restriction_entry)
                },
            );

        Self {
            is_svhc,
            is_restriction,
            svhc_reason,
            restriction_entry,
        }
    }

    fn svhc_reason(&self) -> Option<String> {
        if self.is_svhc {
            Some(self.svhc_reason.clone())
        } else {
            None
        }
    }

    fn restriction_detail(&self) -> Option<String> {
        if self.is_restriction {
            Some(self.restriction_entry.clone())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regulatory_scan_config_default() {
        let config = RegulatoryScanConfig::default();
        assert_eq!(config.interval_secs, 86_400);
        assert!(!config.enabled);
    }

    #[test]
    fn regulatory_scan_config_clone() {
        let config = RegulatoryScanConfig {
            interval_secs: 3600,
            enabled: true,
        };
        let cloned = config.clone();
        assert_eq!(config.interval_secs, cloned.interval_secs);
        assert_eq!(config.enabled, cloned.enabled);
    }

    #[test]
    fn regulatory_scan_config_serde_roundtrip() {
        let config = RegulatoryScanConfig {
            interval_secs: 7200,
            enabled: true,
        };
        let json = serde_json::to_string(&config).unwrap();
        let de: RegulatoryScanConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config.interval_secs, de.interval_secs);
        assert_eq!(config.enabled, de.enabled);
    }

    #[test]
    fn echa_payload_detects_svhc_string() {
        let body = r#"{"substanceName":"Lead chromate","svhcReason":"Carcinogenic"}"#;
        let payload = EchaPayload::from_body(body);
        assert!(payload.is_svhc);
        assert_eq!(payload.svhc_reason, "Carcinogenic");
    }

    #[test]
    fn echa_payload_detects_restriction_string() {
        let body = r#"{"name":"Benzene","restrictionEntry":"Entry 48"}"#;
        let payload = EchaPayload::from_body(body);
        assert!(payload.is_restriction);
        assert_eq!(payload.restriction_entry, "Entry 48");
    }

    #[test]
    fn echa_payload_clean_substance() {
        let body = r#"{"substanceName":"Water"}"#;
        let payload = EchaPayload::from_body(body);
        assert!(!payload.is_svhc);
        assert!(!payload.is_restriction);
    }

    #[test]
    fn echa_payload_handles_lowercase_markers() {
        let body = r#"{"description":"On SVHC candidate list"}"#;
        let payload = EchaPayload::from_body(body);
        assert!(payload.is_svhc);
    }

    #[test]
    fn echa_payload_handles_raw_text_fallback() {
        let body = "This substance is on Annex XVII restriction list";
        let payload = EchaPayload::from_body(body);
        assert!(payload.is_restriction);
    }

    #[test]
    fn svhc_payload_has_reason_when_flagged() {
        let payload = EchaPayload {
            is_svhc: true,
            is_restriction: false,
            svhc_reason: "Toxic".to_string(),
            restriction_entry: String::new(),
        };
        assert_eq!(payload.svhc_reason().as_deref(), Some("Toxic"));
    }

    #[test]
    fn svhc_payload_clean_has_no_reason() {
        let payload = EchaPayload {
            is_svhc: false,
            is_restriction: false,
            svhc_reason: String::new(),
            restriction_entry: String::new(),
        };
        assert!(payload.svhc_reason().is_none());
    }

    #[test]
    fn restriction_payload_has_detail_when_flagged() {
        let payload = EchaPayload {
            is_svhc: false,
            is_restriction: true,
            svhc_reason: String::new(),
            restriction_entry: "Entry 17".to_string(),
        };
        assert_eq!(payload.restriction_detail().as_deref(), Some("Entry 17"));
    }

    #[test]
    fn svhc_reason_helper_respects_flag() {
        let flagged = EchaPayload {
            is_svhc: true,
            is_restriction: false,
            svhc_reason: "PBT".to_string(),
            restriction_entry: String::new(),
        };
        assert_eq!(flagged.svhc_reason().as_deref(), Some("PBT"));

        let clean = EchaPayload {
            is_svhc: false,
            is_restriction: false,
            svhc_reason: "PBT".to_string(),
            restriction_entry: String::new(),
        };
        assert!(clean.svhc_reason().is_none());
    }

    #[test]
    fn restriction_detail_helper_respects_flag() {
        let flagged = EchaPayload {
            is_svhc: false,
            is_restriction: true,
            svhc_reason: String::new(),
            restriction_entry: "Entry 40".to_string(),
        };
        assert_eq!(flagged.restriction_detail().as_deref(), Some("Entry 40"));
    }

    #[test]
    fn svhc_flag_is_observable_when_both_set() {
        // Even if both flags are set, the SVHC field is the one scan_cas checks first.
        let payload = EchaPayload {
            is_svhc: true,
            is_restriction: true,
            svhc_reason: "CMR".to_string(),
            restriction_entry: "Entry 28".to_string(),
        };
        assert!(payload.svhc_reason().is_some());
        assert!(payload.restriction_detail().is_some());
    }

    #[test]
    fn echa_request_delay_is_one_second() {
        assert_eq!(ECHA_REQUEST_DELAY, StdDuration::from_secs(1));
    }

    #[test]
    fn echa_substance_api_url_is_stable() {
        assert!(ECHA_SUBSTANCE_API.contains("echa.europa.eu"));
        assert!(ECHA_SUBSTANCE_API.ends_with("substance"));
    }

    #[test]
    fn scan_region_is_eu() {
        assert_eq!(SCAN_REGION, "EU");
    }
}
