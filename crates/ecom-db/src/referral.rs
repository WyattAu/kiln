//! Customer referral/loyalty code creation and reversible email protection.
//!
//! A customer's stable, opaque `r1_…` code is derived from an HMAC-SHA256
//! blind index of their canonical email plus an AES-GCM-encrypted email
//! envelope — the plaintext email is never stored, and the server can
//! resolve ownership only through the blind-indexed referral table.
//!
//! Callers either mint the code (the payment pipeline, permanent 10%
//! referral codes) or mint-or-**recharge** it (the reorder-reminder worker,
//! which refreshes the discount, opens a fresh validity window and resets
//! per-customer usage so the customer's one recognizable code doubles as
//! the loyalty gesture).

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use rand::RngCore;
use rust_decimal::Decimal;
use sha2::Sha256;
use sqlx::PgPool;
use uuid::Uuid;

const CODE_PREFIX: &str = "r1_";
/// AEAD domain-separation string for referral-code encryption.
///
/// The historical brand name is retained DELIBERATELY: this constant is
/// bound into every stored ciphertext as associated data, so renaming it
/// permanently breaks decryption of all existing referral codes. Treat as
/// an opaque protocol constant — never edit, even for rebranding.
const AAD: &[u8] = b"kingston-peptides-customer-referral-v1";

type HmacSha256 = Hmac<Sha256>;

/// A customer's stable code and the id of its attached `promo_codes` row.
#[derive(Debug, Clone)]
pub struct IssuedReferralCode {
    /// The opaque `r1_…` code to share with the customer.
    pub code: String,
    /// Id of the attached promo row (anchors and usage tracking reference it).
    pub promo_code_id: Uuid,
}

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

/// Decrypt a raw `email_ciphertext` envelope (as stored in
/// `customer_referral_codes`) back to the referrer email. Used for
/// creator-attribution joins; must never be exposed over HTTP.
pub fn decrypt_ciphertext(envelope: &[u8], encryption_key: &str) -> Result<String> {
    let key = key_bytes(encryption_key)?;
    let (nonce_bytes, ciphertext) = envelope
        .split_at_checked(12)
        .ok_or_else(|| anyhow!("invalid referral ciphertext envelope"))?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow!("invalid referral key"))?;
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(nonce_bytes),
            Payload {
                msg: ciphertext,
                aad: AAD,
            },
        )
        .map_err(|_| anyhow!("referral ciphertext authentication failed"))?;
    String::from_utf8(plaintext).context("referral email is not valid UTF-8")
}

/// Create or retrieve the stable referral code for an email address and
/// create its associated percentage promo code.
///
/// When `validity_days` is `Some`, a newly minted promo gets a
/// `valid_until` of that many days, and an existing code is **recharged**:
/// the discount is refreshed to `discount_percent`, a fresh validity window
/// opens, and per-customer usage is reset so the code is usable again in
/// the new window. The payment pipeline passes `None` (permanent referral
/// codes, never modified once minted); the reorder-reminder worker passes
/// its promo window so the customer's single recognizable code doubles as
/// the loyalty gesture.
pub async fn ensure_referral_code(
    pool: &PgPool,
    email: &str,
    encryption_key: &str,
    discount_percent: u8,
    validity_days: Option<i64>,
) -> Result<Option<IssuedReferralCode>> {
    if encryption_key.is_empty() {
        return Ok(None);
    }
    let key = key_bytes(encryption_key)?;
    let email = canonical_email(email);
    if email.is_empty() || !email.contains('@') {
        return Ok(None);
    }
    let index = blind_index(&key, &email)?;
    let discount = Decimal::from(discount_percent);
    let mut tx = pool.begin().await?;

    if let Some((code, promo_code_id)) = sqlx::query_as::<_, (String, Uuid)>(
        "SELECT code, promo_code_id FROM customer_referral_codes WHERE email_blind_index = $1 AND is_active = true",
    )
    .bind(&index)
    .fetch_optional(&mut *tx)
    .await?
    {
        // Recharge path: reorder reminders reopen the customer's existing
        // stable code instead of minting a new one each window.
        if let Some(days) = validity_days {
            sqlx::query(
                r"UPDATE promo_codes
                     SET discount_value = $2,
                         valid_from = now(),
                         valid_until = now() + ($3::int * INTERVAL '1 day'),
                         updated_at = now()
                   WHERE id = $1",
            )
            .bind(promo_code_id)
            .bind(discount)
            .bind(days)
            .execute(&mut *tx)
            .await?;
            // Fresh window = fresh slate: per-customer usage is counted
            // cumulatively on the shared promo row, so without this reset a
            // code spent in a previous window would be dead on arrival.
            sqlx::query("DELETE FROM promo_code_usages WHERE promo_code_id = $1")
                .bind(promo_code_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "UPDATE customer_referral_codes SET discount_percent = $2 WHERE promo_code_id = $1 AND is_active = true",
            )
            .bind(promo_code_id)
            .bind(discount)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        return Ok(Some(IssuedReferralCode {
            code,
            promo_code_id,
        }));
    }

    let (code, ciphertext) = encrypt_email(&key, &email)?;
    let promo_id: (Uuid,) = sqlx::query_as(
        r"INSERT INTO promo_codes
             (code, description, discount_type, discount_value, max_uses_per_customer, valid_from, valid_until)
           VALUES ($1, $2, 'percentage', $3, 1, now(),
                   CASE WHEN $4::bigint IS NULL THEN NULL ELSE now() + ($4::int * INTERVAL '1 day') END)
           RETURNING id",
    )
    .bind(&code)
    .bind("Customer referral discount")
    .bind(discount)
    .bind(validity_days)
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
    Ok(Some(IssuedReferralCode {
        code,
        promo_code_id: promo_id.0,
    }))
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
