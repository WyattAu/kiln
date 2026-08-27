//! TOTP multi-factor authentication and recovery codes.

/// TOTP generation and verification errors.
#[derive(Debug, thiserror::Error)]
pub enum TotpError {
    /// The secret encoding is invalid.
    #[error("invalid secret encoding")]
    InvalidSecret,
    /// The code is wrong or expired.
    #[error("invalid code")]
    InvalidCode,
    /// Internal generation failure.
    #[error("generation error: {0}")]
    Generation(String),
}

use rand::Rng;
use totp_rs::{Algorithm, Secret, TOTP};
/// Envelope for a TOTP secret meant for storage encryption upstream
/// (secrets at rest MUST be encrypted by the caller, e.g. AES-GCM with the
/// MFA_SECRET key; this module only generates and verifies).
#[derive(Debug, Clone)]
pub struct TotpEnrollment {
    /// Base32-encoded secret (store encrypted).
    pub secret_base32: String,
    /// `otpauth://` URL for authenticator apps and QR codes.
    pub otpauth_url: String,
}

/// Generate a new TOTP enrollment (30s step, SHA-1, 6 digits — the
/// authenticator-app-compatible standard).
pub fn generate_totp_enrollment(
    account_name: &str,
    issuer: &str,
) -> Result<TotpEnrollment, TotpError> {
    let Secret::Encoded(secret_base32) = Secret::generate_secret().to_encoded() else {
        return Err(TotpError::Generation(
            "TOTP secret generation failed".to_string(),
        ));
    };
    let totp = totp_from_secret(&secret_base32, account_name, issuer)?;
    Ok(TotpEnrollment {
        otpauth_url: totp.get_url(),
        secret_base32,
    })
}

fn totp_from_secret(secret_base32: &str, account: &str, issuer: &str) -> Result<TOTP, TotpError> {
    let secret = Secret::Encoded(secret_base32.to_string());
    let raw = secret.to_bytes().map_err(|_| TotpError::InvalidSecret)?;
    TOTP::new(
        Algorithm::SHA1,
        6,
        1,
        30,
        raw,
        Some(issuer.to_string()),
        account.to_string(),
    )
    .map_err(|e| TotpError::Generation(e.to_string()))
}

/// Verify a 6-digit TOTP code against a secret. Accepts ±1 step (±30s) of
/// clock drift.
pub fn verify_totp(
    secret_base32: &str,
    account: &str,
    issuer: &str,
    code: &str,
) -> Result<bool, TotpError> {
    let totp = totp_from_secret(secret_base32, account, issuer)?;
    Ok(totp.check_current(code).unwrap_or(false))
}

/// Generate `count` random 10-character alphanumeric recovery codes
/// (returned plaintext once for display; the caller stores only hashes).
pub fn generate_recovery_codes(count: usize) -> Vec<String> {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rng();
    (0..count)
        .map(|_| {
            (0..10)
                .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
                .collect()
        })
        .collect()
}

/// Hash a recovery code for storage (SHA-256 hex — the codes are
/// high-entropy 10-char strings, so a fast hash is acceptable, matching
/// the API-key design).
pub fn hash_recovery_code(code: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(code.trim().to_uppercase().as_bytes());
    hex::encode(h.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totp_enroll_and_verify() {
        let env = generate_totp_enrollment("user@example.com", "KP Test").unwrap();
        assert!(!env.secret_base32.is_empty());
        assert!(env.otpauth_url.starts_with("otpauth://totp/"));

        let totp = totp_from_secret(&env.secret_base32, "user@example.com", "KP Test").unwrap();
        let code = totp.generate_current().unwrap();
        assert!(verify_totp(&env.secret_base32, "user@example.com", "KP Test", &code).unwrap());
    }

    #[test]
    fn totp_verify_rejects_wrong_code() {
        let env = generate_totp_enrollment("u@x.com", "KP").unwrap();
        assert!(!verify_totp(&env.secret_base32, "u@x.com", "KP", "000000").unwrap());
    }

    #[test]
    fn recovery_codes_unique_and_hashable() {
        let codes = generate_recovery_codes(8);
        assert_eq!(codes.len(), 8);
        assert!(codes.iter().all(|c| c.len() == 10));
        let set: std::collections::HashSet<_> = codes.clone().into_iter().collect();
        assert_eq!(set.len(), 8, "recovery codes must be unique");
        let h1 = hash_recovery_code(&codes[0]);
        let h2 = hash_recovery_code(&codes[0]);
        assert_eq!(h1, h2);
        assert_ne!(h1, hash_recovery_code(&codes[1]));
    }

    #[test]
    fn recovery_code_hash_normalizes_case_and_space() {
        assert_eq!(
            hash_recovery_code("abcd123456"),
            hash_recovery_code(" abcd123456 ".to_uppercase().as_str())
        );
    }
}
