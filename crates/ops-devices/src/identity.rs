//! Per-device credentials: hashed secrets, constant-time verification.

use sha2::{Digest, Sha256};

/// A device's stored credential material.
///
/// The raw secret is shown once at enrollment and never stored — only
/// its SHA-256 (devices authenticate over TLS-protected channels with
/// high-entropy secrets, and offline brute-force resistance comes from
/// secret length; argon2 per device handshake would price out the
/// telemetry path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCredentials {
    /// Owning device id.
    pub device_id: uuid::Uuid,
    /// Hex-encoded SHA-256 of the raw secret.
    pub secret_hash: String,
}

/// Hash a raw device secret for storage.
#[must_use]
pub fn hash_secret(raw: &str) -> String {
    let digest = Sha256::digest(raw.as_bytes());
    hex::encode(digest)
}

impl DeviceCredentials {
    /// Build stored credentials from a raw secret (hashing it).
    #[must_use]
    pub fn from_raw(device_id: uuid::Uuid, raw: &str) -> Self {
        Self {
            device_id,
            secret_hash: hash_secret(raw),
        }
    }

    /// Verify a presented secret in constant time.
    #[must_use]
    pub fn verify(&self, presented: &str) -> bool {
        constant_time_eq::constant_time_eq(
            self.secret_hash.as_bytes(),
            hash_secret(presented).as_bytes(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_verification() {
        let creds = DeviceCredentials::from_raw(uuid::Uuid::new_v4(), "device-secret-1");
        assert!(creds.verify("device-secret-1"));
        assert!(!creds.verify("device-secret-2"));
        assert!(!creds.verify(""));
    }

    #[test]
    fn raw_secret_never_stored() {
        let raw = "super-secret";
        let creds = DeviceCredentials::from_raw(uuid::Uuid::new_v4(), raw);
        assert_ne!(creds.secret_hash, raw);
        assert_eq!(creds.secret_hash.len(), 64, "sha256 hex");
    }
}
