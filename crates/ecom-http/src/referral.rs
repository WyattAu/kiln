//! Customer referral-code creation and reversible email protection.

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::Sha256;
use sqlx::PgPool;

const CODE_PREFIX: &str = "r1_";
const AAD: &[u8] = b"kingston-peptides-customer-referral-v1";

type HmacSha256 = Hmac<Sha256>;

fn canonical_email(email: &str) -> String {
    email.trim().to_lowercase()
}

fn key_bytes(key: &str) -> Result<[u8; 32]> {
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(key)
        .context("REFERRAL_ENCRYPTION_KEY must be base64")?;
    decoded
        .try_into()
        .map_err(|_| anyhow!("REFERRAL_ENCRYPTION_KEY must decode to exactly 32 bytes"))
}

fn blind_index(key: &[u8; 32], email: &str) -> Result<Vec<u8>> {
    let mut mac =
        <HmacSha256 as Mac>::new_from_slice(key).map_err(|_| anyhow!("invalid referral key"))?;
    mac.update(b"blind-index:");
    mac.update(email.as_bytes());
    Ok(mac.finalize().into_bytes().to_vec())
}

fn encrypt_email(key: &[u8; 32], email: &str) -> Result<(String, Vec<u8>)> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("invalid referral key"))?;
    let mut nonce_bytes = [0u8; 12];
    rand::rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: email.as_bytes(),
                aad: AAD,
            },
        )
        .map_err(|_| anyhow!("failed to encrypt referral email"))?;
    let mut envelope = nonce_bytes.to_vec();
    envelope.extend(ciphertext);
    Ok((
        format!("{CODE_PREFIX}{}", URL_SAFE_NO_PAD.encode(&envelope)),
        envelope,
    ))
}

/// Decrypt an opaque referral code for controlled server-side attribution.
/// This must not be exposed through a public HTTP response.
pub fn decrypt_referral_code(code: &str, encryption_key: &str) -> Result<String> {
    let key = key_bytes(encryption_key)?;
    let encoded = code
        .strip_prefix(CODE_PREFIX)
        .ok_or_else(|| anyhow!("invalid referral code version"))?;
    let envelope = URL_SAFE_NO_PAD
        .decode(encoded)
        .context("invalid referral code encoding")?;
    let (nonce_bytes, ciphertext) = envelope
        .split_at_checked(12)
        .ok_or_else(|| anyhow!("invalid referral code envelope"))?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow!("invalid referral key"))?;
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(nonce_bytes),
            Payload {
                msg: ciphertext,
                aad: AAD,
            },
        )
        .map_err(|_| anyhow!("referral code authentication failed"))?;
    String::from_utf8(plaintext).context("referral email is not valid UTF-8")
}

/// Create or retrieve the stable referral code for an email address and create
/// its associated percentage promo code.
pub async fn ensure_referral_code(
    pool: &PgPool,
    email: &str,
    encryption_key: &str,
    discount_percent: u8,
) -> Result<Option<String>> {
    if encryption_key.is_empty() {
        return Ok(None);
    }
    let key = key_bytes(encryption_key)?;
    let email = canonical_email(email);
    if email.is_empty() || !email.contains('@') {
        return Ok(None);
    }
    let index = blind_index(&key, &email)?;
    let mut tx = pool.begin().await?;

    if let Some(existing) = sqlx::query_scalar::<_, String>(
        "SELECT code FROM customer_referral_codes WHERE email_blind_index = $1 AND is_active = true",
    )
    .bind(&index)
    .fetch_optional(&mut *tx)
    .await?
    {
        tx.commit().await?;
        return Ok(Some(existing));
    }

    let (code, ciphertext) = encrypt_email(&key, &email)?;
    let discount = rust_decimal::Decimal::from(discount_percent);
    let promo_id: (uuid::Uuid,) = sqlx::query_as(
        r"INSERT INTO promo_codes
             (code, description, discount_type, discount_value, max_uses_per_customer)
           VALUES ($1, $2, 'percentage', $3, 1)
           RETURNING id",
    )
    .bind(&code)
    .bind("Customer referral discount")
    .bind(discount)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        r"INSERT INTO customer_referral_codes
             (code, email_ciphertext, email_blind_index, promo_code_id, discount_percent)
           VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(&code)
    .bind(ciphertext)
    .bind(index)
    .bind(promo_id.0)
    .bind(discount)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(code))
}

/// Return whether a submitted code belongs to an active customer referral.
pub async fn is_customer_referral_code(pool: &PgPool, code: &str) -> Result<bool> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM customer_referral_codes WHERE code = $1 AND is_active = true)",
    )
    .bind(code.trim())
    .fetch_one(pool)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn referral_code_round_trips_with_key() {
        let key = base64::engine::general_purpose::STANDARD.encode([7_u8; 32]);
        let (code, _) = encrypt_email(&[7_u8; 32], "customer@example.com").unwrap();
        assert_eq!(
            decrypt_referral_code(&code, &key).unwrap(),
            "customer@example.com"
        );
    }

    #[test]
    fn referral_code_rejects_wrong_key() {
        let wrong = base64::engine::general_purpose::STANDARD.encode([8_u8; 32]);
        let (code, _) = encrypt_email(&[7_u8; 32], "customer@example.com").unwrap();
        assert!(decrypt_referral_code(&code, &wrong).is_err());
    }
}
