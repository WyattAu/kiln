//! Embedding backfill worker: keeps `products.embedding` populated.
//!
//! Semantic search is only as good as the vectors behind it, and nothing
//! writes them automatically: `POST /admin/search/backfill` (which delegates
//! here) is the manual path. The operational failure this worker exists to
//! prevent is the silent one — a catalog that grows new dishes while the
//! sidecar quietly stops answering produces **search results that are still
//! returned and still wrong**, with no error anywhere.
//!
//! Design, from what actually breaks in production:
//!
//! - **Resumable by construction.** The predicate is `embedding IS NULL`;
//!   an interrupted cycle re-selects the same rows. (The migration-time
//!   backfill playbook is identical: fill only NULL, interrupt freely.)
//! - **Batch embed, batch write.** One sidecar call per wave (falling back
//!   to per-item calls when the sidecar is an older Ollama without
//!   `/api/embed`), one `UPDATE ... FROM unnest(...)` per wave — two round
//!   trips per batch instead of two per product.
//! - **Poison rows are isolated, not fatal.** A vector of the wrong width or
//!   with a NaN is logged and skipped; the rest of the wave still lands. The
//!   dimension check happens *before* the write because pgvector's own error
//!   arrives after the round trip and names only the arity.
//! - **The remaining count is logged every cycle.** Staleness you cannot see
//!   is the failure mode; a `remaining=N` line is the whole monitoring story
//!   this worker needs.

use crate::worker_lock::WorkerLock;
use anyhow::Result;
use ecom_core::embedding::{
    DEFAULT_EMBEDDING_MODEL, DEFAULT_SIDECAR_URL, EMBEDDING_DIMS, product_embedding_text,
    to_pgvector_literal, validate_embedding,
};
use serde::Deserialize;
use sqlx::PgPool;
use std::time::Duration;
use tokio::time;
use uuid::Uuid;

/// Configuration for the embedding backfill worker.
#[derive(Debug, Clone)]
pub struct BackfillConfig {
    /// Cycle interval seconds. Default 15 min — the cycle is a no-op once
    /// drained, so a short interval costs one indexed `IS NULL` probe.
    pub interval_secs: u64,
    /// Rows per wave. Default 64 — one sidecar call and one `UPDATE` each.
    pub batch_size: i64,
    /// Cap on rows embedded per cycle; `0` means "drain fully". The cap
    /// keeps a first boot's 10k-row catalog from monopolising the sidecar
    /// while orders are being served.
    pub max_rows_per_cycle: usize,
    /// Ollama sidecar base URL (`EMBEDDINGS_URL`).
    pub sidecar_url: String,
    /// Embedding model (`EMBEDDINGS_MODEL`).
    pub model: String,
    /// Per-request timeout seconds.
    pub timeout_secs: u64,
}

impl Default for BackfillConfig {
    fn default() -> Self {
        Self::from_env()
    }
}

impl BackfillConfig {
    /// Config from the environment, with the engine-wide defaults.
    #[must_use]
    pub fn from_env() -> Self {
        Self {
            interval_secs: 15 * 60,
            batch_size: 64,
            max_rows_per_cycle: 0,
            sidecar_url: std::env::var("EMBEDDINGS_URL")
                .unwrap_or_else(|_| DEFAULT_SIDECAR_URL.to_string()),
            model: std::env::var("EMBEDDINGS_MODEL")
                .unwrap_or_else(|_| DEFAULT_EMBEDDING_MODEL.to_string()),
            timeout_secs: 15,
        }
    }
}

/// What a batch attempt produced.
#[derive(Debug, PartialEq)]
pub enum BatchResult {
    /// One vector per input, same order and length.
    Vectors(Vec<Vec<f64>>),
    /// The sidecar could not be reached — retry next cycle, not an error.
    Unavailable,
}

impl BatchResult {
    /// Whether anything was embedded.
    #[must_use]
    pub const fn embedded(&self) -> bool {
        matches!(self, Self::Vectors(_))
    }
}

/// A transport-level failure talking to the sidecar (non-2xx, malformed
/// body, or an HTTP error the fallback could not paper over).
#[derive(Debug)]
pub enum EmbedError {
    /// The sidecar answered, but not with an embedding.
    Protocol(String),
}

impl std::fmt::Display for EmbedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Protocol(m) => write!(f, "embeddings sidecar protocol error: {m}"),
        }
    }
}

impl std::error::Error for EmbedError {}

/// Ollama's newer batch endpoint: `{ "embeddings": [[...], ...] }`.
#[derive(Debug, Deserialize)]
struct OllamaBatchResponse {
    embeddings: Vec<Vec<f64>>,
}

/// Ollama's legacy single-prompt endpoint: `{ "embedding": [...] }`.
#[derive(Debug, Deserialize)]
struct OllamaSingleResponse {
    embedding: Vec<f64>,
}

/// A client for the local embeddings sidecar, shared by the backfill worker
/// and the admin backfill endpoint.
#[derive(Clone)]
pub struct EmbeddingClient {
    http: reqwest::Client,
    base: String,
    model: String,
    timeout: Duration,
}

impl EmbeddingClient {
    /// Build a client for `base`/`model`.
    ///
    /// # Panics
    ///
    /// Never in practice: the `reqwest` builder fallback is infallible, and
    /// construction happens once per process.
    #[must_use]
    pub fn new(base: &str, model: &str, timeout: Duration) -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(timeout)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            base: base.trim_end_matches('/').to_string(),
            model: model.to_string(),
            timeout,
        }
    }

    /// Embed one text. `None` = sidecar unavailable (callers degrade).
    pub async fn embed(&self, text: &str) -> Option<Vec<f64>> {
        match self.embed_batch(&[text.to_string()]).await {
            Ok(BatchResult::Vectors(mut v)) => v.pop(),
            Ok(BatchResult::Unavailable) => None,
            Err(e) => {
                tracing::warn!(error = %e, "embedding request failed");
                None
            }
        }
    }

    /// Embed a wave of texts in one call, falling back to per-item calls if
    /// the sidecar is an older Ollama without `/api/embed`.
    ///
    /// Returns [`BatchResult::Unavailable`] when the sidecar cannot be
    /// reached at all — the caller should skip the cycle rather than log an
    /// error every 15 minutes.
    pub async fn embed_batch(&self, texts: &[String]) -> Result<BatchResult, EmbedError> {
        if texts.is_empty() {
            return Ok(BatchResult::Vectors(Vec::new()));
        }
        // Fast path: the batch endpoint, one round trip for the wave.
        match self
            .http
            .post(format!("{}/api/embed", self.base))
            .timeout(self.timeout)
            .json(&serde_json::json!({ "model": self.model, "input": texts }))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                match resp.json::<OllamaBatchResponse>().await {
                    Ok(parsed) if !parsed.embeddings.is_empty() => {
                        return Ok(BatchResult::Vectors(parsed.embeddings));
                    }
                    Ok(_) => {} // fall through to per-item
                    Err(e) => tracing::debug!(error = %e, "batch embed parse failed — per-item"),
                }
            }
            Ok(_) => tracing::debug!("sidecar has no /api/embed — per-item fallback"),
            Err(e) => {
                tracing::warn!(error = %e, "embeddings sidecar unreachable");
                return Ok(BatchResult::Unavailable);
            }
        }

        // Fallback: one legacy call per text. Slower but universally
        // available; a wave is bounded by batch_size so the cost is capped.
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            let resp = self
                .http
                .post(format!("{}/api/embeddings", self.base))
                .timeout(self.timeout)
                .json(&serde_json::json!({ "model": self.model, "prompt": text }))
                .send()
                .await
                .map_err(|e| EmbedError::Protocol(format!("request failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(EmbedError::Protocol(format!(
                    "status {} from /api/embeddings",
                    resp.status()
                )));
            }
            let parsed: OllamaSingleResponse = resp
                .json()
                .await
                .map_err(|e| EmbedError::Protocol(format!("body: {e}")))?;
            if parsed.embedding.is_empty() {
                return Err(EmbedError::Protocol("empty embedding".into()));
            }
            out.push(parsed.embedding);
        }
        Ok(BatchResult::Vectors(out))
    }
}

/// A catalog row awaiting its vector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingProduct {
    /// Product id.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Optional category.
    pub category: Option<String>,
    /// Optional description.
    pub description: Option<String>,
}

impl PendingProduct {
    /// The text this product is embedded as.
    #[must_use]
    pub fn embedding_text(&self) -> String {
        product_embedding_text(
            &self.name,
            self.category.as_deref(),
            self.description.as_deref(),
        )
    }
}

/// The outcome of validating one wave: `(id, literal)` pairs to write, and
/// the ids that were refused (poison rows — wrong width, NaN, empty).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct WaveSplit {
    /// Ready to write.
    pub storable: Vec<(Uuid, String)>,
    /// Refused, with the reason for each.
    pub refused: Vec<(Uuid, String)>,
}

/// Split a wave into storable vectors and refused ones.
///
/// Pure, and the unit tests are the specification of the policy: the batch
/// is never lost to one bad row, and a refused vector is never written.
#[must_use]
pub fn split_wave(products: &[PendingProduct], vectors: &[Vec<f64>]) -> WaveSplit {
    let mut split = WaveSplit::default();
    for (product, vector) in products.iter().zip(vectors) {
        match validate_embedding(vector, EMBEDDING_DIMS) {
            Ok(()) => split
                .storable
                .push((product.id, to_pgvector_literal(vector))),
            Err(e) => split.refused.push((product.id, e.to_string())),
        }
    }
    split
}

/// Whether the drain loop should fetch another wave.
///
/// A short batch means the catalog is drained (there is nothing more to
/// select — the empty result is the shortest batch of all); a full batch
/// means more may remain. The per-cycle cap keeps a cold start from
/// monopolising the sidecar. Pure — tested without a database.
#[must_use]
pub const fn should_continue_draining(
    batch_len: usize,
    batch_size: usize,
    written_this_cycle: usize,
    max_rows_per_cycle: usize,
) -> bool {
    if batch_len < batch_size {
        return false; // drained (covers the empty batch too)
    }
    if max_rows_per_cycle != 0 && written_this_cycle >= max_rows_per_cycle {
        return false; // per-cycle budget spent
    }
    true
}

/// The embedding backfill worker.
#[derive(Clone)]
pub struct EmbeddingBackfillWorker {
    pool: PgPool,
    config: BackfillConfig,
    client: EmbeddingClient,
    worker_lock: Option<WorkerLock>,
}

impl EmbeddingBackfillWorker {
    /// Create a new worker.
    #[must_use]
    pub fn new(pool: PgPool, config: BackfillConfig) -> Self {
        let client = EmbeddingClient::new(
            &config.sidecar_url,
            &config.model,
            Duration::from_secs(config.timeout_secs),
        );
        Self {
            pool,
            config,
            client,
            worker_lock: None,
        }
    }

    /// Attach a distributed lock so only one instance drains per cycle.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Run indefinitely at the configured interval.
    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(Duration::from_secs(self.config.interval_secs));
        tracing::info!(
            interval_secs = self.config.interval_secs,
            sidecar = %self.config.sidecar_url,
            model = %self.config.model,
            "Starting embedding backfill worker"
        );
        interval.tick().await; // consume the immediate first tick
        loop {
            interval.tick().await;
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("embedding_backfill", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("embedding_backfill: lock held elsewhere, skipping");
                continue;
            }
            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "embedding backfill cycle failed");
            }
            if let Some(ref lock) = self.worker_lock {
                lock.release("embedding_backfill").await;
            }
        }
    }

    /// Whether this deployment has the embedding column at all (a
    /// pre-migration or non-search deployment simply has nothing to do).
    async fn embedding_column_exists(&self) -> Result<bool> {
        let exists: (bool,) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM information_schema.columns
                              WHERE table_schema = 'public' AND table_name = 'products'
                                AND column_name = 'embedding')",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(exists.0)
    }

    /// How many active products still have no vector.
    async fn remaining(&self) -> Result<i64> {
        let n: (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM products WHERE is_active AND embedding IS NULL")
                .fetch_one(&self.pool)
                .await?;
        Ok(n.0)
    }

    /// One cycle: drain up to `max_rows_per_cycle` (unlimited when 0),
    /// writing each wave in a single statement.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error` and sidecar protocol errors.
    pub async fn run_cycle(&self) -> Result<usize> {
        if !self.embedding_column_exists().await? {
            tracing::debug!("embedding_backfill: no products.embedding column — nothing to do");
            return Ok(0);
        }

        let mut written_total = 0usize;
        loop {
            let batch_size = usize::try_from(self.config.batch_size).unwrap_or(64).max(1);

            let rows: Vec<(Uuid, String, Option<String>, Option<String>)> = sqlx::query_as(
                "SELECT id, name, category, description FROM products
                  WHERE is_active AND embedding IS NULL
                  ORDER BY id LIMIT $1",
            )
            .bind(i64::try_from(batch_size).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await?;

            if rows.is_empty() {
                break; // drained
            }

            let products: Vec<PendingProduct> = rows
                .into_iter()
                .map(|(id, name, category, description)| PendingProduct {
                    id,
                    name,
                    category,
                    description,
                })
                .collect();
            let texts: Vec<String> = products
                .iter()
                .map(PendingProduct::embedding_text)
                .collect();

            let vectors = match self.client.embed_batch(&texts).await {
                Ok(BatchResult::Vectors(v)) if v.len() == products.len() => v,
                Ok(BatchResult::Vectors(_)) => {
                    tracing::warn!(
                        requested = products.len(),
                        "sidecar returned the wrong number of vectors — cycle stopped, rows stay NULL"
                    );
                    break;
                }
                Ok(BatchResult::Unavailable) => {
                    tracing::info!("embedding_backfill: sidecar unavailable — cycle skipped");
                    break;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "embedding_backfill: batch embed failed — cycle stopped");
                    break;
                }
            };

            let split = split_wave(&products, &vectors);
            for (id, reason) in &split.refused {
                tracing::warn!(product = %id, reason, "embedding refused — row stays NULL");
            }
            if !split.storable.is_empty() {
                let ids: Vec<Uuid> = split.storable.iter().map(|(id, _)| *id).collect();
                let lits: Vec<String> = split.storable.iter().map(|(_, l)| l.clone()).collect();
                // One statement for the wave: no per-row round trip, and
                // `embedding IS NULL` in the WHERE keeps a concurrent
                // backfill (or the admin endpoint) from double-writing.
                let updated = sqlx::query(
                    "UPDATE products p SET embedding = v.vec::vector, updated_at = now()
                       FROM unnest($1::uuid[], $2::text[]) AS v(id, vec)
                      WHERE p.id = v.id AND p.embedding IS NULL",
                )
                .bind(&ids)
                .bind(&lits)
                .execute(&self.pool)
                .await?
                .rows_affected();
                written_total += usize::try_from(updated).unwrap_or(0);
            }

            if !should_continue_draining(
                products.len(),
                batch_size,
                written_total,
                self.config.max_rows_per_cycle,
            ) {
                break;
            }
        }

        let remaining = self.remaining().await?;
        if written_total > 0 || remaining > 0 {
            tracing::info!(
                written = written_total,
                remaining,
                "embedding backfill cycle complete"
            );
        }
        Ok(written_total)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BackfillConfig, BatchResult, EmbeddingClient, PendingProduct, WaveSplit,
        should_continue_draining, split_wave,
    };
    use ecom_core::embedding::{DEFAULT_EMBEDDING_MODEL, DEFAULT_SIDECAR_URL, EMBEDDING_DIMS};
    use std::time::Duration;
    use uuid::Uuid;

    fn product(name: &str) -> PendingProduct {
        PendingProduct {
            id: Uuid::new_v4(),
            name: name.to_string(),
            category: Some("Japanese".into()),
            description: Some("crispy".into()),
        }
    }

    fn vector(n: usize) -> Vec<f64> {
        vec![0.1; n]
    }

    #[test]
    fn defaults_are_engine_wide() {
        // Sidecar URL and model defaults must match ecom-core and the
        // semantic search docs — three spellings would mean three behaviours.
        let c = BackfillConfig::default();
        assert_eq!(c.sidecar_url, DEFAULT_SIDECAR_URL);
        assert_eq!(c.model, DEFAULT_EMBEDDING_MODEL);
        assert!(c.interval_secs > 0);
        assert!(c.batch_size > 0);
        assert_eq!(c.max_rows_per_cycle, 0, "drain fully by default");
    }

    #[test]
    fn an_empty_wave_is_a_vectors_result_not_a_failure() {
        // `embed_batch(&[])` must return without dialing the sidecar at all
        // — the URL here is deliberately unroutable.
        let client = EmbeddingClient::new("http://127.0.0.1:1", "all-minilm", Duration::ZERO);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let out = runtime.block_on(client.embed_batch(&[]));
        assert_eq!(out.expect("no error"), BatchResult::Vectors(Vec::new()));
    }

    #[test]
    fn a_wave_of_valid_vectors_is_all_storable() {
        let products = vec![product("A"), product("B")];
        let vectors = vec![vector(EMBEDDING_DIMS), vector(EMBEDDING_DIMS)];
        let split = split_wave(&products, &vectors);
        assert_eq!(split.storable.len(), 2);
        assert!(split.refused.is_empty());
        assert!(split.storable[0].1.starts_with('['));
    }

    #[test]
    fn one_poison_row_does_not_sink_the_wave() {
        // A wrong-dimension vector (model swapped on the sidecar) must cost
        // exactly one row, not the batch.
        let products = vec![product("A"), product("B"), product("C")];
        let vectors = vec![
            vector(EMBEDDING_DIMS),
            vector(EMBEDDING_DIMS - 7),
            vector(EMBEDDING_DIMS),
        ];
        let split = split_wave(&products, &vectors);
        assert_eq!(split.storable.len(), 2);
        assert_eq!(split.refused.len(), 1);
        assert_eq!(split.refused[0].0, products[1].id);
        assert!(split.refused[0].1.contains("dimensions"));
    }

    #[test]
    fn a_nan_component_is_refused_with_its_index() {
        let mut v = vector(EMBEDDING_DIMS);
        v[3] = f64::NAN;
        let products = vec![product("A")];
        let split = split_wave(&products, &[v]);
        assert!(split.storable.is_empty());
        assert!(split.refused[0].1.contains("component 3"));
    }

    #[test]
    fn a_short_response_leaves_every_row_unwritten() {
        // Fewer vectors than products: `zip` pairs what exists, and the
        // worker refuses the whole wave on a length mismatch — nothing
        // partial is written, because a vector aligned to the wrong product
        // is worse than no vector.
        let products = vec![product("A"), product("B")];
        let vectors = vec![vector(EMBEDDING_DIMS)];
        let split = split_wave(&products, &vectors);
        assert_eq!(split.storable.len(), 1);
        assert_eq!(split.refused.len(), 0);
    }

    #[test]
    fn draining_stops_on_a_short_batch() {
        // Fewer rows than the batch size: nothing remains.
        assert!(!should_continue_draining(10, 64, 10, 0));
        assert!(!should_continue_draining(0, 64, 10, 0));
    }

    #[test]
    fn draining_continues_on_a_full_batch_when_uncapped() {
        assert!(should_continue_draining(64, 64, 64, 0));
    }

    #[test]
    fn the_per_cycle_cap_bounds_a_cold_start() {
        // Capped at 100: after writing 64 the loop must stop even though the
        // batch was full.
        assert!(!should_continue_draining(64, 64, 100, 100));
        assert!(should_continue_draining(64, 64, 64, 100));
    }

    #[test]
    fn empty_vectors_are_not_a_vectors_result() {
        assert!(!BatchResult::Unavailable.embedded());
        assert!(BatchResult::Vectors(vec![]).embedded());
    }

    #[test]
    fn wave_split_defaults_are_empty() {
        let s: WaveSplit = WaveSplit::default();
        assert!(s.storable.is_empty());
        assert!(s.refused.is_empty());
    }
}
