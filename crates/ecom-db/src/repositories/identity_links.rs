//! Identity stitching: links anonymous `visitor_ids` to known identities
//! (customer accounts, email addresses) across touchpoints. Powers the
//! unified Customer 360 view and attribution waterfalls.

use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Link a visitor to a customer account (login, checkout).
pub async fn link_visitor_to_customer(
    pool: &PgPool,
    visitor_id: &str,
    customer_id: Uuid,
    linked_by: &str,
    confidence: f64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r"INSERT INTO analytics_identity_links (visitor_id, customer_id, linked_by, source_type, source_id, confidence)
         VALUES ($1, $2, $3, 'login', $4, $5)
         ON CONFLICT (visitor_id, customer_id) DO UPDATE
           SET last_confirmed_at = now(),
               confidence = GREATEST(analytics_identity_links.confidence, EXCLUDED.confidence)",
    )
    .bind(visitor_id)
    .bind(customer_id)
    .bind(linked_by)
    .bind(customer_id.to_string())
    .bind(confidence)
    .execute(pool)
    .await?;
    Ok(())
}

/// Link a visitor to an email (checkout with email, email click).
pub async fn link_visitor_to_email(
    pool: &PgPool,
    visitor_id: &str,
    email: &str,
    linked_by: &str,
    confidence: f64,
) -> Result<(), sqlx::Error> {
    let email_key = sha256_hex(&email.to_lowercase());
    sqlx::query(
        r"INSERT INTO analytics_identity_links (visitor_id, email_key, linked_by, source_type, source_id, confidence)
         VALUES ($1, $2, $3, 'email', $4, $5)
         ON CONFLICT DO NOTHING",
    )
    .bind(visitor_id)
    .bind(&email_key)
    .bind(linked_by)
    .bind(&email_key[..16])
    .bind(confidence)
    .execute(pool)
    .await?;
    Ok(())
}

/// Resolve all known identities for a visitor (for Customer 360).
pub async fn resolve_identities(
    pool: &PgPool,
    visitor_id: &str,
) -> Result<Vec<(Option<Uuid>, Option<String>, String, f64)>, sqlx::Error> {
    sqlx::query_as::<_, (Option<Uuid>, Option<String>, String, f64)>(
        r"SELECT customer_id, email_key, linked_by, confidence
           FROM analytics_identity_links
          WHERE visitor_id = $1
          ORDER BY confidence DESC, last_confirmed_at DESC",
    )
    .bind(visitor_id)
    .fetch_all(pool)
    .await
}

fn sha256_hex(input: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let result = hasher.finalize();
    result.iter().fold(String::new(), |mut acc, b| {
        use std::fmt::Write;
        let _ = write!(acc, "{b:02x}");
        acc
    })
}
