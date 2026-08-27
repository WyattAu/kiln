//! Password hashing and policy.
//!
//! Argon2id hashing plus a policy shared by register / change / reset.
//! Policy violations return [`PasswordError::BadRequest`] with an actionable
//! message so the frontend can render them directly.

use argon2::password_hash::SaltString;
use argon2::password_hash::rand_core::OsRng;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};

/// Password validation and hashing errors.
#[derive(Debug, thiserror::Error)]
pub enum PasswordError {
    /// The password violates the policy (too short, missing character class).
    #[error("policy violation: {0}")]
    Policy(String),
    /// Hashing failed.
    #[error("hash error: {0}")]
    Hash(String),
}

/// Password policy: at least 8 characters with one uppercase, one lowercase
/// and one digit.
pub fn validate_password_policy(password: &str) -> Result<(), PasswordError> {
    if password.len() < 8 {
        return Err(PasswordError::Policy(
            "Password must be at least 8 characters long".into(),
        ));
    }
    if !password.chars().any(char::is_uppercase) {
        return Err(PasswordError::Policy(
            "Password must contain at least one uppercase letter".into(),
        ));
    }
    if !password.chars().any(char::is_lowercase) {
        return Err(PasswordError::Policy(
            "Password must contain at least one lowercase letter".into(),
        ));
    }
    if !password.chars().any(|c| c.is_ascii_digit()) {
        return Err(PasswordError::Policy(
            "Password must contain at least one number".into(),
        ));
    }
    Ok(())
}

/// Hash a password with Argon2id and a fresh random salt.
pub fn hash_password(password: &str) -> Result<String, PasswordError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| PasswordError::Hash(e.to_string()))
}

/// Verify a password against a stored Argon2 hash.
pub fn verify_password(password: &str, hash: &str) -> Result<bool, PasswordError> {
    let parsed = PasswordHash::new(hash)
        .map_err(|_| PasswordError::Hash("Invalid stored password hash".to_string()))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_accepts_strong_password() {
        assert!(validate_password_policy("Passw0rd!").is_ok());
    }

    #[test]
    fn policy_rejects_weak_passwords() {
        assert!(validate_password_policy("short1A").is_err());
        assert!(validate_password_policy("alllowercase1").is_err());
        assert!(validate_password_policy("ALLUPPERCASE1").is_err());
        assert!(validate_password_policy("NoDigitsHere").is_err());
    }

    #[test]
    fn hash_and_verify_roundtrip() {
        let h = hash_password("Passw0rd!").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("Passw0rd!", &h).unwrap());
        assert!(!verify_password("wrong", &h).unwrap());
    }
}
