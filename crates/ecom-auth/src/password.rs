//! Password hashing and policy.
//!
//! Argon2id hashing plus a policy shared by register / change / reset.
//! Policy violations return [`CoreError::BadRequest`] with an actionable
//! message so the frontend can render them directly.

use argon2::password_hash::SaltString;
use argon2::password_hash::rand_core::OsRng;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use ecom_core::CoreError;

/// Password policy: at least 8 characters with one uppercase, one lowercase
/// and one digit.
pub fn validate_password_policy(password: &str) -> Result<(), CoreError> {
    if password.len() < 8 {
        return Err(CoreError::BadRequest(
            "Password must be at least 8 characters long".into(),
        ));
    }
    if !password.chars().any(char::is_uppercase) {
        return Err(CoreError::BadRequest(
            "Password must contain at least one uppercase letter".into(),
        ));
    }
    if !password.chars().any(char::is_lowercase) {
        return Err(CoreError::BadRequest(
            "Password must contain at least one lowercase letter".into(),
        ));
    }
    if !password.chars().any(|c| c.is_ascii_digit()) {
        return Err(CoreError::BadRequest(
            "Password must contain at least one number".into(),
        ));
    }
    Ok(())
}

/// Hash a password with Argon2id and a fresh random salt.
pub fn hash_password(password: &str) -> Result<String, CoreError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| CoreError::Internal(e.into()))
}

/// Verify a password against a stored Argon2 hash.
pub fn verify_password(password: &str, hash: &str) -> Result<bool, CoreError> {
    let parsed = PasswordHash::new(hash)
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid stored password hash")))?;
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
