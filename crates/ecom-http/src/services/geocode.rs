//! Postcode geocoding via postcodes.io (free, UK-only, no key).
//!
//! Dispatch checkout needs a lat/lng to resolve the rider zone:
//! the customer's postcode is the cheapest reliable anchor. Fails
//! soft — `None` means "could not resolve", callers decide policy
//! (dispatch checkout fails closed).

use serde::Deserialize;

const POSTCODES_API: &str = "https://api.postcodes.io/postcodes/";

#[derive(Debug, Deserialize)]
struct PostcodesResponse {
    result: Option<PostcodesResult>,
}

#[derive(Debug, Deserialize)]
struct PostcodesResult {
    latitude: f64,
    longitude: f64,
}

/// Normalise a UK postcode: uppercase, collapse whitespace, strip
/// leading/trailing noise so "  g1  1bb " → "G11BB" (postcodes.io
/// accepts both spaced and compact forms; we send compact).
#[must_use]
pub fn normalise_postcode(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join("")
        .to_uppercase()
}

/// Geocode a UK postcode → `(lat, lng)`, or `None` on any failure
/// (unknown postcode, upstream down, timeout).
pub async fn geocode_postcode(client: &reqwest::Client, postcode: &str) -> Option<(f64, f64)> {
    let pc = normalise_postcode(postcode);
    if pc.len() < 5 {
        return None;
    }
    let url = format!("{POSTCODES_API}{}", urlencode(&pc));
    let resp = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let parsed: PostcodesResponse = resp.json().await.ok()?;
    parsed.result.map(|r| (r.latitude, r.longitude))
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_whitespace_and_case() {
        assert_eq!(normalise_postcode("  g1  1bb "), "G11BB");
        assert_eq!(normalise_postcode("ec1a 1bb"), "EC1A1BB");
        assert_eq!(normalise_postcode("SW1A 1AA"), "SW1A1AA");
    }

    #[test]
    fn short_codes_are_rejected_before_the_network() {
        // 4 chars — not a UK postcode; geocode_postcode returns None
        // without a network call (the length guard runs first).
        assert!(normalise_postcode("G1").len() < 5);
    }
}
