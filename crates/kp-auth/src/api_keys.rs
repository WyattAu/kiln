//! API keys: generation, hashing, and scope enforcement.
//!
//! Key format: `kp_live_<26 random chars>`. Only a SHA-256 hash of the full
//! key is stored; lookups use the stored `key_prefix` (first 12 chars of the
//! raw key) to narrow candidates, then a constant-time hash comparison.

/// API key generation and hashing errors.
#[derive(Debug, thiserror::Error)]
pub enum ApiKeyError {
    /// Key generation failure.
    #[error("generation error: {0}")]
    Generation(String),
    /// Scope validation failure.
    #[error("invalid scope: {0}")]
    InvalidScope(String),
    /// Authorization denied.
    #[error("unauthorized")]
    Unauthorized,
}

use rand::Rng;
use sha2::{Digest, Sha256};

/// Prefix for all live API keys.
pub const API_KEY_PREFIX: &str = "kp_live_";

/// A newly generated API key together with its stored hash and prefix.
#[derive(Debug, Clone)]
pub struct GeneratedKey {
    /// The full raw key. Shown exactly once; never stored.
    pub raw: String,
    /// SHA-256 hash (hex) of the raw key — store this.
    pub hash: String,
    /// First 12 characters of the raw key (incl. `kp_live_`) for display.
    pub display_prefix: String,
}

/// Generate a new API key.
#[must_use]
pub fn generate_api_key() -> GeneratedKey {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    let body: String = (0..26)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect();
    let raw = format!("{API_KEY_PREFIX}{body}");
    let hash = hash_api_key(&raw);
    let display_prefix = raw.chars().take(12).collect();
    GeneratedKey {
        raw,
        hash,
        display_prefix,
    }
}

/// SHA-256 hash of a full raw key (hex encoded).
#[must_use]
pub fn hash_api_key(raw: &str) -> String {
    let mut h = Sha256::new();
    h.update(raw.as_bytes());
    hex::encode(h.finalize())
}

/// Extract the lookup prefix from a raw key (same 12 chars as display).
#[must_use]
pub fn prefix_of(raw: &str) -> String {
    raw.chars().take(12).collect()
}

/// Parse an `Authorization: ApiKey <raw>` header value into the raw key.
pub fn parse_api_key_header(value: &str) -> Result<String, ApiKeyError> {
    value
        .strip_prefix("ApiKey ")
        .filter(|k| k.starts_with(API_KEY_PREFIX))
        .map(str::to_string)
        .ok_or(ApiKeyError::Unauthorized)
}

/// A single required scope, e.g. `products:read`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Scope(pub String);

impl Scope {
    #[must_use]
    pub fn new(s: &str) -> Self {
        Self(s.to_string())
    }

    /// Whether `self` is satisfied by any of the granted scopes.
    /// The wildcard scope `admin` grants everything.
    #[must_use]
    pub fn granted_by(&self, granted: &[String]) -> bool {
        granted.iter().any(|g| g == "admin" || g == &self.0)
    }
}

/// Check a set of required scopes against granted scopes.
#[must_use]
pub fn scopes_satisfied(required: &[Scope], granted: &[String]) -> bool {
    required.iter().all(|r| r.granted_by(granted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_keys_are_unique_and_wellformed() {
        let a = generate_api_key();
        let b = generate_api_key();
        assert!(a.raw.starts_with("kp_live_"));
        assert_eq!(a.raw.len(), API_KEY_PREFIX.len() + 26);
        assert_ne!(a.raw, b.raw);
        assert_ne!(a.hash, b.hash);
        assert_eq!(a.display_prefix.len(), 12);
        assert!(a.display_prefix.starts_with("kp_live_"));
    }

    #[test]
    fn hash_is_deterministic_and_verifies() {
        let k = generate_api_key();
        assert_eq!(hash_api_key(&k.raw), k.hash);
        assert_eq!(hash_api_key(&k.raw), hash_api_key(&k.raw));
        assert_ne!(hash_api_key("kp_live_other"), k.hash);
        assert_eq!(prefix_of(&k.raw), k.display_prefix);
    }

    #[test]
    fn header_parsing() {
        let k = generate_api_key();
        assert_eq!(
            parse_api_key_header(&format!("ApiKey {}", k.raw)).unwrap(),
            k.raw
        );
        assert!(parse_api_key_header("Bearer abc").is_err());
        assert!(parse_api_key_header("ApiKey badprefix").is_err());
    }

    #[test]
    fn scope_checks() {
        let granted = vec!["products:read".to_string(), "orders:read".to_string()];
        assert!(scopes_satisfied(&[Scope::new("products:read")], &granted));
        assert!(!scopes_satisfied(&[Scope::new("products:write")], &granted));
        // admin wildcard grants everything
        let admin = vec!["admin".to_string()];
        assert!(scopes_satisfied(
            &[Scope::new("products:write"), Scope::new("gdpr:erase")],
            &admin
        ));
        // empty required = always satisfied
        assert!(scopes_satisfied(&[], &[]));
    }
}
