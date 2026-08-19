//! Shared promo-minting utilities for the marketing workers.
//!
//! Both the abandoned-cart worker and the reorder-reminder worker mint
//! unique single-use percentage promo codes for customers. This module is
//! the single home for the code generator, the discount-percent formatter,
//! and the unique-violation detector so the two workers can't drift.

use rust_decimal::Decimal;
use uuid::Uuid;

/// Maximum attempts to insert a promo before giving up on the code generation.
///
/// Collisions against `promo_codes.code UNIQUE` are astronomically rare at 32
/// bits of entropy, but the retry makes the DB the arbiter.
pub const MAX_PROMO_MINT_ATTEMPTS: usize = 5;

/// Code alphabet without look-alike characters (no `0/O`, `1/I/L`).
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Generate an 8-character random code suffix (40 bits of entropy).
///
/// The first 5 bytes of a random UUID (40 bits) are split into 5-bit base32
/// groups, so every entry of the 32-char [`CODE_ALPHABET`] is reachable (a
/// hex-nibble mapping could only ever hit the first 16). No RNG dependency
/// needed. Deliberately *not* a hash of the email: a deterministic code would
/// leak PII when screenshotted/shared, and would be guessable for known
/// addresses. Idempotency is handled by the per-customer/per-order anchor
/// rows, not by code derivation.
fn promo_code_suffix() -> String {
    let uuid = Uuid::new_v4();
    let bytes = uuid.as_bytes();
    (0..8)
        .map(|i| {
            let bit = i * 5;
            let byte = bit / 8;
            let offset = bit % 8;
            // Extract 5 bits starting at `offset` of `bytes[byte]`, spilling
            // into the next byte when the group crosses a byte boundary.
            let mut idx = bytes[byte] >> offset;
            if offset > 3 {
                idx |= bytes[byte + 1] << (8 - offset);
            }
            CODE_ALPHABET[usize::from(idx & 0x1F)] as char
        })
        .collect()
}

/// Build a full promo code, e.g. `ABCDEFGH`.
#[must_use]
pub fn recovery_promo_code() -> String {
    promo_code_suffix()
}

/// Format a discount percentage for the email copy: `15`, not `15.00`.
/// Money gets two decimals via [`crate::templates::format_amount`];
/// percentages are rendered without scale.
#[must_use]
pub fn format_discount_percent(d: Decimal) -> String {
    format!("{}", d.normalize())
}

/// Whether a sqlx error is a Postgres unique-violation (`23505`).
#[must_use]
pub fn is_unique_violation(e: &sqlx::Error) -> bool {
    matches!(
        e,
        sqlx::Error::Database(db) if db.code().as_deref() == Some("23505")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_promo_code_is_8_random_chars() {
        let code = recovery_promo_code();
        assert_eq!(code.len(), 8, "got: {code}");
        assert!(!code.contains('-'), "got: {code}");
    }

    #[test]
    fn recovery_promo_code_uses_only_unambiguous_alphabet() {
        for _ in 0..100 {
            let code = recovery_promo_code();
            for ch in code.chars() {
                assert!(
                    CODE_ALPHABET.contains(&(ch as u8)),
                    "look-alike or invalid char in code: {code}"
                );
            }
        }
    }

    #[test]
    fn recovery_promo_codes_are_unique_across_generations() {
        // 40-bit entropy + the UNIQUE constraint backstop; a sample of 1000
        // must have zero collisions (birthday bound ≈ sqrt(2^40) ≈ 1M).
        let codes: std::collections::HashSet<String> =
            (0..1000).map(|_| recovery_promo_code()).collect();
        assert_eq!(codes.len(), 1000);
    }

    #[test]
    fn recovery_promo_code_reaches_full_alphabet() {
        // The base32 mapping must make all 32 alphabet entries reachable
        // (a hex-nibble mapping only ever hits the first 16). With 40 bits
        // of entropy and 2000 samples, every char appears with probability
        // ≈ 1 − 32·(31/32)^2000 ≈ 1; the 28 bound is far below that.
        let mut seen = std::collections::HashSet::new();
        for _ in 0..2000 {
            for ch in promo_code_suffix().chars() {
                seen.insert(ch);
            }
        }
        assert!(
            seen.len() >= 28,
            "expected most of the 32-char alphabet, saw {}",
            seen.len()
        );
    }

    #[test]
    fn format_discount_percent_omits_zero_scale() {
        assert_eq!(format_discount_percent(Decimal::new(15, 0)), "15");
        assert_eq!(format_discount_percent(Decimal::new(125, 1)), "12.5");
        assert_eq!(format_discount_percent(Decimal::new(15, 2)), "0.15");
    }

    #[test]
    fn unique_violation_detection() {
        assert!(!is_unique_violation(&sqlx::Error::RowNotFound));
    }
}
