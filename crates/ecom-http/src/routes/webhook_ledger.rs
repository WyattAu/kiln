//! Durable webhook receipt ledger — claim / mark-processed / release.
//!
//! `RESEARCH_LOOP` cycle 3, iteration 1. The cycle-2 landing wrote the
//! receipt *before* processing, which silently defeated redelivery: a
//! transient failure made the provider's retry collide with its own
//! receipt and get skipped as a "replay". At-least-once needs a
//! **claim/release** protocol, not a bare insert:
//!
//! 1. [`claim`] inserts the receipt (`ON CONFLICT DO NOTHING`). A zero-row
//!    result means this exact event was already processed — a provider
//!    replay — and the caller must acknowledge without touching state.
//! 2. The caller processes the effects.
//! 3. On success [`mark_processed`] stamps `processed_at`.
//! 4. On failure [`release`] drops the claim, so the provider's retry
//!    re-claims and re-processes the event. This is the step that makes
//!    the contract *at-least-once* rather than at-most-once-with-a-502.
//!
//! The spec side is `Omni.Webhook` (Kiln/ecom-engine-spec): the ledger is
//! monotone once processed, and a failed attempt leaves no trace that can
//! suppress the retry.
//!
//! Grounding: Kleppmann, *Designing Data-Intensive Applications* ch. 11
//! (at-least-once delivery + idempotent effects); Stripe's webhook
//! event-id receipts.

use sqlx::PgPool;

/// Outcome of [`claim`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// The receipt was inserted by this call — the caller owns processing.
    Acquired,
    /// A receipt already existed: either a processed replay, or another
    /// delivery attempt still in flight (acknowledge, do not process).
    AlreadyClaimed,
}

/// Claim an inbound provider event, recording its receipt.
///
/// `payload` is the raw signed body, kept for forensics; it is not parsed
/// here so every rail can use this helper unchanged.
///
/// # Errors
///
/// Returns the `sqlx` error when the ledger is unreachable. Callers MUST
/// treat that as a failed delivery (return 5xx) rather than processing
/// without a receipt — an effect with no receipt is exactly the
/// at-most-once failure this ledger exists to remove.
pub async fn claim(
    pool: &PgPool,
    source: &str,
    event_id: &str,
    payload: &str,
) -> Result<Claim, sqlx::Error> {
    let inserted = sqlx::query(
        "INSERT INTO webhook_events (source, event_id, payload)
         VALUES ($1, $2, $3)
         ON CONFLICT (source, event_id) DO NOTHING",
    )
    .bind(source)
    .bind(event_id)
    .bind(payload)
    .execute(pool)
    .await?;
    Ok(if inserted.rows_affected() == 0 {
        Claim::AlreadyClaimed
    } else {
        Claim::Acquired
    })
}

/// Stamp a claimed receipt as processed.
///
/// Idempotent: a replayed call is harmless.
pub async fn mark_processed(
    pool: &PgPool,
    source: &str,
    event_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE webhook_events SET processed_at = now()
         WHERE source = $1 AND event_id = $2",
    )
    .bind(source)
    .bind(event_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Release a claim after a failed processing attempt.
///
/// Without this the provider's retry would collide with the stale receipt
/// and be discarded as a replay — losing the event while reporting a
/// failure, the worst of both contracts.
pub async fn release(pool: &PgPool, source: &str, event_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM webhook_events WHERE source = $1 AND event_id = $2")
        .bind(source)
        .bind(event_id)
        .execute(pool)
        .await?;
    Ok(())
}
