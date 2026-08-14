//! Business logic for batch operations shared across route handlers.
//!
//! Extracted from `admin_batches.rs` to keep route handlers thin
//! (HTTP concern only) and business logic testable independently.

use ecom_core::CoreError;
use ecom_core::types::{validate_constituents, BatchConstituent};
use ecom_db::repositories::batch_repo::{BatchRow, UpdateBatch};
use uuid::Uuid;

use crate::ports::BatchPort;

/// Thin service wrapper around the batch port for operations that need
/// coordination across multiple repo calls (`OCC` check + `status_history` append).
pub struct BatchService<'a> {
    repo: &'a dyn BatchPort,
}

impl<'a> BatchService<'a> {
    /// Create a new service backed by the given batch port.
    pub const fn new(repo: &'a dyn BatchPort) -> Self {
        Self { repo }
    }

    /// Update a batch with optimistic concurrency control.
    ///
    /// # Arguments
    /// * `id` - The batch UUID to update.
    /// * `body` - The update payload from the client.
    /// * `if_unmodified_since` - Optional RFC 2822 header value for OCC check.
    ///   If the batch's `updated_at` is newer than this timestamp, the request
    ///   is rejected with a 409 Conflict.
    ///
    /// # Status history
    /// If the update causes a status change, this method appends an entry to
    /// `status_history` so both the PATCH and the dedicated status endpoint
    /// produce identical audit rows. The `user_id` for this entry is hardcoded
    /// to `"admin"` since the PATCH path doesn't carry user context (future:
    /// extract from auth middleware).
    pub async fn update_batch(
        &self,
        id: Uuid,
        body: UpdateBatch,
        if_unmodified_since: Option<&str>,
    ) -> Result<BatchRow, CoreError> {
        // Fetch current state once — serves both OCC check AND status-change
        // detection so the PATCH-through-edit path appends to status_history.
        let previous = self
            .repo
            .find_by_id(id, false)
            .await?
            .ok_or_else(|| CoreError::NotFound("Batch not found".into()))?;
        let previous_status = previous.status.clone();

        // Optimistic concurrency: if the client sends If-Unmodified-Since,
        // compare it against the current `updated_at` and reject stale writes
        // with 409 Conflict. Zero DB-layer changes — pure service concern.
        if let Some(header_val) = if_unmodified_since {
            let client_time =
                chrono::DateTime::parse_from_rfc2822(header_val).map_err(|_| {
                    CoreError::BadRequest(
                        "Invalid If-Unmodified-Since header. Use RFC 2822 format (e.g. 'Mon, 07 Jul 2025 12:00:00 GMT').".into(),
                    )
                })?;
            let client_time_utc = client_time.with_timezone(&chrono::Utc);
            if previous.updated_at > client_time_utc {
                return Err(CoreError::Conflict(
                    "Batch was modified since your last fetch. Reload and retry.".into(),
                ));
            }
        }

        // Server-side validation for constituents (the frontend also validates,
        // but this is the authoritative gate so no caller can persist garbage).
        // `null`/absent keeps the existing value; `[]` clears it (same contract
        // as `certificates`/`test_methods`).
        if let Some(constituents) = body.constituents.as_ref() {
            let parsed: Vec<BatchConstituent> = serde_json::from_value(constituents.clone())
                .map_err(|e| {
                    CoreError::BadRequest(format!("Invalid constituents payload: {e}"))
                })?;
            validate_constituents(&parsed)?;
        }

        let batch = self.repo.update(id, body).await?;

        // When status changes via the generic PATCH endpoint, mirror the
        // dedicated `POST /batches/{id}/status` endpoint by appending to
        // `status_history` so both code paths produce identical audit rows.
        if batch.status != previous_status {
            self.repo
                .append_status_history(id, &batch.status, "admin")
                .await?;
        }

        Ok(batch)
    }
}
