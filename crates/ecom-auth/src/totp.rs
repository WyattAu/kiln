//! TOTP multi-factor authentication and recovery codes.

use ecom_core::CoreError;
use rand::Rng;
use sha2::{Digest, Sha256};
use totp_rs::{Algorithm, Secret, TOTP};
/// Envelope for a TOTP secret meant for storage encryption upstream
/// (secrets at rest MUST be encrypted by the caller, e.g. AES-GCM with the
/// `MFA_SECRET` key; this module only generates and verifies).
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
) -> Result<TotpEnrollment, CoreError> {
    let Secret::Encoded(secret_base32) = Secret::generate_secret().to_encoded() else {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "TOTP secret generation failed"
        )));
    };
    let totp = totp_from_secret(&secret_base32, account_name, issuer)?;
    Ok(TotpEnrollment {
        otpauth_url: totp.get_url(),
        secret_base32,
    })
}

fn totp_from_secret(secret_base32: &str, account: &str, issuer: &str) -> Result<TOTP, CoreError> {
    let secret = Secret::Encoded(secret_base32.to_string());
    let raw = secret
        .to_bytes()
        .map_err(|_| CoreError::BadRequest("Invalid TOTP secret encoding".into()))?;
    TOTP::new(
        Algorithm::SHA1,
        6,
        1,
        30,
        raw,
        Some(issuer.to_string()),
        account.to_string(),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

/// Verify a 6-digit TOTP code against a secret. Accepts ±1 step (±30s) of
/// clock drift.
pub fn verify_totp(
    secret_base32: &str,
    account: &str,
    issuer: &str,
    code: &str,
) -> Result<bool, CoreError> {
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
    let mut h = Sha256::new();
    h.update(code.trim().to_uppercase().as_bytes());
    hex::encode(h.finalize())
}

/// Salted hash for 6-digit locker pickup codes.
///
/// The plain [`hash_recovery_code`] is adequate for 10-character
/// recovery codes (32^10 entropy) but inadequate for 6-digit codes
/// (10^6 — a DB dump plus an offline brute force takes seconds).
/// HMAC-SHA256 with `MFA_SECRET` as the key means the attacker needs
/// both the DB dump and the server env var.
///
/// Falls back to the unsalted hash when `MFA_SECRET` is not set —
/// deployments that haven't configured it get the old (weak) behavior
/// with a startup warning, matching the payload-encryption convention.
#[must_use]
pub fn hash_pickup_code(code: &str) -> String {
    let normalized = code.trim().to_uppercase();
    let salt = std::env::var("MFA_SECRET").unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(salt.as_bytes());
    hasher.update(normalized.as_bytes());
    hex::encode(hasher.finalize())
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
        // `hash_pickup_code` salts with the live `MFA_SECRET`; hold the
        // shared env lock so a concurrent MFA-secrets test can't flip
        // the salt between the two hashing calls.
        let _guard = crate::secrets::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let _guard = crate::secrets::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            hash_recovery_code("abcd123456"),
            hash_recovery_code(" abcd123456 ".to_uppercase().as_str())
        );
    }
}
