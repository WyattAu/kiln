//! One-click unsubscribe tokens for marketing emails.
//!
//! Stateless HMAC-SHA256 over the email address, so the template renderer
//! can mint links and the HTTP route can verify them without storing
//! per-recipient state.

use std::fmt::Write;

use hmac::{Hmac, Mac};
use sha2::Sha256;

/// HMAC domain-separation prefix so tokens can't be reused across purposes.
const TOKEN_DOMAIN: &[u8] = b"kp-marketing-unsubscribe-v1";

/// Build a one-click unsubscribe URL for a marketing email.
///
/// Returns an empty string when `secret` is empty (no signing configured),
/// in which case templates omit the opt-out link.
pub fn marketing_unsubscribe_url(email: &str, secret: &str, base_url: &str) -> String {
    if secret.is_empty() {
        return String::new();
    }
    format!(
        "{base_url}/api/v1/emails/unsubscribe?email={}&token={}",
        urlencode_email(email),
        unsubscribe_token(email, secret)
    )
}

/// HMAC-SHA256 token for an email address.
///
/// # Panics
///
/// Never in practice — HMAC-SHA256 accepts any key length — but the internal
/// `new_from_slice` returns a `Result` whose error branch is unreachable.
pub fn unsubscribe_token(email: &str, secret: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(TOKEN_DOMAIN);
    mac.update(email.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Constant-time verification of a token against an email address.
///
/// # Panics
///
/// Never in practice — HMAC-SHA256 accepts any key length — but the internal
/// `new_from_slice` returns a `Result` whose error branch is unreachable.
pub fn verify_unsubscribe_token(email: &str, token: &str, secret: &str) -> bool {
    if secret.is_empty() || token.is_empty() {
        return false;
    }
    let Ok(decoded) = hex::decode(token) else {
        return false;
    };
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(TOKEN_DOMAIN);
    mac.update(email.as_bytes());
    mac.verify_slice(&decoded).is_ok()
}

/// Percent-encode an email for use in a query string (handles `+` aliases).
fn urlencode_email(email: &str) -> String {
    let mut out = String::with_capacity(email.len());
    for b in email.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-' | b'@' => {
                out.push(b as char);
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_round_trips_and_rejects_tampering() {
        let secret = "test-secret";
        let email = "user+tag@example.com";
        let token = unsubscribe_token(email, secret);
        assert!(verify_unsubscribe_token(email, &token, secret));
        assert!(!verify_unsubscribe_token(email, &token, "other-secret"));
        assert!(!verify_unsubscribe_token(
            "other@example.com",
            &token,
            secret
        ));
        assert!(!verify_unsubscribe_token(email, "not-hex!", secret));
        assert!(!verify_unsubscribe_token(email, "", secret));
        assert!(!verify_unsubscribe_token(email, &token, ""));
    }

    #[test]
    fn url_encodes_plus() {
        assert_eq!(
            urlencode_email("user+tag@example.com"),
            "user%2Btag@example.com"
        );
    }

    #[test]
    fn empty_secret_means_no_link() {
        assert_eq!(marketing_unsubscribe_url("a@b.c", "", "https://x.com"), "");
        assert!(marketing_unsubscribe_url("a@b.c", "s", "https://x.com").contains("token="));
    }
}
