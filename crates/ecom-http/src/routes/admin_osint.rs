//! Admin OSINT domain recon (G-PLATFORM breadth).
//!
//! One-shot passive/active lookups against a target domain for
//! competitive analysis and own-brand posture checks: DNS (A, MX, NS,
//! TXT), HTTP response fingerprint (status, server, title), and
//! robots.txt insights (sitemaps, disallow rules). Lookup only —
//! nothing is stored.

use axum::extract::State;
use axum::Json;
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct ReconRequest {
    /// Target domain (e.g. `competitor.example` — no scheme).
    pub domain: String,
}

#[derive(Debug, Serialize)]
struct DnsSection {
    a: Vec<String>,
    ptr: Vec<String>,
    mx: Vec<String>,
    ns: Vec<String>,
    txt: Vec<String>,
}

/// Fetch robots.txt and derive sitemap hints + disallow count.
async fn robots_insight(
    client: &reqwest::Client,
    domain: &str,
) -> Result<Value, CoreError> {
    let url = format!("https://{domain}/robots.txt");
    let body = client
        .get(&url)
        .header("User-Agent", "ecom-osint/0.1")
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("robots fetch: {e}")))?;
    if !body.status().is_success() {
        return Ok(json!({ "found": false, "status": body.status().as_u16() }));
    }
    let text = body
        .text()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("robots read: {e}")))?;
    let sitemaps: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("Sitemap:"))
        .map(str::trim)
        .collect();
    let disallows = text
        .lines()
        .filter(|l| l.to_lowercase().starts_with("disallow:"))
        .count();
    Ok(json!({
        "found": true,
        "sitemaps": sitemaps,
        "disallow_rules": disallows,
    }))
}

/// GET /api/v1/admin/osint/subdomains?domain=X — certificate
/// transparency subdomain enumeration via crt.sh (unique names from
/// CT logs, capped at 200). Slow upstream: allow up to 30s; timeouts
/// yield an empty list, not an error.
pub async fn subdomains(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<ReconRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let _ = state;
    let domain = q.domain.trim().trim_end_matches('/').to_string();
    if domain.is_empty() || domain.len() > 253 {
        return Err(CoreError::BadRequest("domain required".into()));
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| CoreError::Internal(e.into()))?;
    let url = format!(
        "https://crt.sh/?q=%25.{domain}&output=json"
    );
    let mut names: Vec<String> = Vec::new();
    if let Ok(resp) = client
        .get(&url)
        .header("User-Agent", "ecom-osint/0.1")
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(entries) = resp.json::<Value>().await {
                if let Some(arr) = entries.as_array() {
                    let mut seen = BTreeSet::new();
                    for entry in arr {
                        if let Some(name) = entry.get("name_value").and_then(Value::as_str) {
                            for n in name.split('\n') {
                                let n = n.trim().strip_prefix("*.").unwrap_or(n.trim());
                                if n.ends_with(&domain) && seen.insert(n.to_string()) {
                                    names.push(n.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    names.sort();
    names.truncate(200);
    Ok(Json(ApiResponse::ok(json!({
        "domain": domain,
        "count": names.len(),
        "subdomains": names,
    }))))
}

/// GET /api/v1/admin/osint/domain?domain=X — one-shot recon.
pub async fn domain_recon(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<ReconRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let domain = q.domain.trim().trim_end_matches('/').to_string();
    if domain.is_empty()
        || domain.len() > 253
        || domain.starts_with("http")
        || domain.contains('/')
    {
        return Err(CoreError::BadRequest(
            "domain must be a bare hostname (no scheme, no path)".into(),
        ));
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| CoreError::Internal(e.into()))?;

    // ── DNS ─────────────────────────────────────────────
    let dns = {
        // DNS-over-HTTPS (Cloudflare JSON API) — no native DNS stack needed.
        async fn doh(
            client: &reqwest::Client,
            name: &str,
            rtype: &str,
        ) -> Option<Value> {
            let resp = client
                .get("https://cloudflare-dns.com/dns-query")
                .header("Accept", "application/dns-json")
                .query(&[("name", name), ("type", rtype)])
                .timeout(std::time::Duration::from_secs(5))
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            resp.json::<Value>().await.ok()
        }

        let answer_values = |v: &Value| -> Vec<String> {
            v.get("Answer")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|r| r.get("data").and_then(Value::as_str))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };

        let a_answer = doh(&client, &domain, "A").await.unwrap_or(Value::Null);
        let mx_answer = doh(&client, &domain, "MX").await.unwrap_or(Value::Null);
        let ns_answer = doh(&client, &domain, "NS").await.unwrap_or(Value::Null);
        let txt_answer = doh(&client, &domain, "TXT").await.unwrap_or(Value::Null);

        let ptr_answer = {
            let first = answer_values(&a_answer).first().cloned();
            match first {
                Some(ip) => {
                    let arpa: String = format!(
                        "{}.in-addr.arpa",
                        ip.split('.').rev().collect::<Vec<_>>().join(".")
                    );
                    match doh(&client, &arpa, "PTR").await {
                        Some(v) => answer_values(&v),
                        None => Vec::new(),
                    }
                }
                None => Vec::new(),
            }
        };
        DnsSection {
            a: answer_values(&a_answer),
            ptr: ptr_answer,
            mx: answer_values(&mx_answer),
            ns: answer_values(&ns_answer),
            txt: answer_values(&txt_answer),
        }
    };

    // ── HTTP fingerprint + security-header posture ──────
    let (http, security) = {
        let resp = client
            .get(format!("https://{domain}/"))
            .header("User-Agent", "ecom-osint/0.1")
            .send()
            .await;
        match resp {
            Ok(r) => {
                let status = r.status().as_u16();
                let server = r
                    .headers()
                    .get("server")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let powered = r
                    .headers()
                    .get("x-powered-by")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                // Security-header posture: present/absent per header.
                let mut security = serde_json::Map::new();
                for header in [
                    "strict-transport-security",
                    "content-security-policy",
                    "x-frame-options",
                    "x-content-type-options",
                    "referrer-policy",
                    "permissions-policy",
                ] {
                    security.insert(
                        header.to_string(),
                        json!(r.headers().contains_key(header)),
                    );
                }
                let snippet = r.text().await.unwrap_or_default();
                let title = snippet
                    .split("<title>")
                    .nth(1)
                    .and_then(|t| t.split("</title>").next())
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(200)
                    .collect::<String>();
                (
                    json!({
                        "status": status,
                        "server": server,
                        "x_powered_by": powered,
                        "title": title,
                    }),
                    Value::Object(security),
                )
            }
            Err(e) => (
                json!({ "status": null, "error": e.to_string() }),
                Value::Null,
            ),
        }
    };

    let robots = robots_insight(&client, &domain).await.unwrap_or_else(|e| {
        json!({ "found": false, "error": e.to_string() })
    });

    let _ = state;
    // BGP origin-ASN for the first A record (RIPEstat - keyless, reliable;
    // bgpview.io was frequently unreachable).
    let bgp = match dns.a.first() {
        Some(ip) => {
            let resp = client
                .get(format!(
                    "https://stat.ripe.net/data/prefix-overview/data.json?resource={ip}"
                ))
                .timeout(std::time::Duration::from_secs(10))
                .send()
                .await;
            match resp {
                Ok(r) if r.status().is_success() => {
                    let v: Value = r.json().await.unwrap_or(Value::Null);
                    let asn0 = v
                        .pointer("/data/asns/0")
                        .cloned()
                        .unwrap_or(Value::Null);
                    json!({
                        "asn": asn0.get("asn"),
                        "holder": asn0.get("holder"),
                        "source": "ripestat",
                    })
                }
                Ok(r) => json!({ "error": format!("ripestat returned {}", r.status()) }),
                Err(e) => json!({ "error": e.to_string() }),
            }
        }
        None => Value::Null,
    };

    Ok(Json(ApiResponse::ok(json!({
        "domain": domain,
        "dns": {
            "a": dns.a,
            "ptr": dns.ptr,
            "mx": dns.mx,
            "ns": dns.ns,
            "txt": dns.txt,
        },
        "http": http,
        "security": security,
        "bgp": bgp,
        "robots": robots,
    }))))
}
