//! Encryption-at-rest for MFA secrets (TOTP payloads).
//!
//! AES-256-GCM with a key from `MFA_SECRET` (base64, 32 bytes). When the
//! env var is absent the payloads are stored plaintext with a one-time
//! warning — the DB is not the intended boundary, but encryption raises
//! the bar for dump exfiltration. Envelope format: `mfa1:<b64(nonce||
//! ciphertext)>`; values without the prefix are treated as plaintext
//! (migration-safe reads).

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};

/// Encryption/sealing errors for secret storage.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    /// Invalid key length (expected 32 bytes base64).
    #[error("invalid key: {0}")]
    InvalidKey(String),
    /// Encryption operation failed.
    #[error("encryption failed: {0}")]
    Encrypt(String),
    /// Decryption operation failed (wrong key or corrupted data).
    #[error("decryption failed: {0}")]
    Decrypt(String),
}

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

const PREFIX: &str = "mfa1:";
const AAD: &[u8] = b"ecom-auth/mfa-payload/v1";

fn key_bytes() -> Result<Option<[u8; 32]>, SecretError> {
    let Ok(key) = std::env::var("MFA_SECRET") else {
        tracing::warn!("MFA_SECRET not set — TOTP secrets will be stored unencrypted");
        return Ok(None);
    };
    let decoded = STANDARD
        .decode(key.trim())
        .map_err(|e| SecretError::Encrypt(e.to_string()))?;
    decoded.try_into().map(|k: [u8; 32]| Some(k)).map_err(|_| {
        SecretError::Encrypt("MFA_SECRET must be base64 decoding to exactly 32 bytes".to_string())
    })
}

/// Encrypt a secret payload for storage (no-op without `MFA_SECRET`).
pub fn seal(plaintext: &str) -> Result<String, SecretError> {
    let Some(key) = key_bytes()? else {
        return Ok(plaintext.to_string());
    };
    let cipher =
        Aes256Gcm::new_from_slice(&key).map_err(|e| SecretError::Encrypt(e.to_string()))?;
    let mut nonce_bytes = [0u8; 12];
    use rand::RngCore;
    rand::rng().fill_bytes(&mut nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: plaintext.as_bytes(),
                aad: AAD,
            },
        )
        .map_err(|_| SecretError::Encrypt("mfa encrypt failed".to_string()))?;
    let mut envelope = nonce_bytes.to_vec();
    envelope.extend_from_slice(&ciphertext);
    Ok(format!("{PREFIX}{}", STANDARD.encode(&envelope)))
}

/// Decrypt a stored payload (pass-through for plaintext/prefixed-less).
pub fn open(stored: &str) -> Result<String, SecretError> {
    let Some(encoded) = stored.strip_prefix(PREFIX) else {
        return Ok(stored.to_string());
    };
    let Some(key) = key_bytes()? else {
        return Err(SecretError::Encrypt(
            "MFA payload is encrypted but MFA_SECRET is not set".to_string(),
        ));
    };
    let envelope = STANDARD
        .decode(encoded)
        .map_err(|e| SecretError::InvalidKey(e.to_string()))?;
    let Some((nonce_bytes, ciphertext)) = envelope.split_at_checked(12) else {
        return Err(SecretError::InvalidKey("invalid MFA envelope".to_string()));
    };
    let cipher =
        Aes256Gcm::new_from_slice(&key).map_err(|e| SecretError::Encrypt(e.to_string()))?;
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(nonce_bytes),
            Payload {
                msg: ciphertext,
                aad: AAD,
            },
        )
        .map_err(|_| SecretError::Decrypt("decryption failed".to_string()))?;
    String::from_utf8(plaintext)
        .map_err(|_| SecretError::InvalidKey("invalid mfa payload".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;

    fn set_key() {
        let key = [42u8; 32];
        unsafe { std::env::set_var("MFA_SECRET", STANDARD.encode(key)) };
    }

    fn clear_key() {
        unsafe { std::env::remove_var("MFA_SECRET") };
    }

    #[test]
    fn seal_open_roundtrip() {
        set_key();
        let sealed = seal("JBSWY3DPEHPK3PXP").unwrap();
        assert!(sealed.starts_with(PREFIX));
        assert!(!sealed.contains("JBSWY3DPEHPK3PXP"));
        assert_eq!(open(&sealed).unwrap(), "JBSWY3DPEHPK3PXP");
        clear_key();
    }

    #[test]
    fn plaintext_passthrough_without_key() {
        clear_key();
        assert_eq!(seal("plain").unwrap(), "plain");
        assert_eq!(open("plain").unwrap(), "plain");
    }

    #[test]
    fn tampered_envelope_rejected() {
        set_key();
        let sealed = seal("secret").unwrap();
        let _ = sealed;
        let tampered = format!("{PREFIX}AAAAaaaaAAAAaaaa");
        assert!(open(&tampered).is_err());
        clear_key();
    }
}
