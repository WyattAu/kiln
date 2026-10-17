//! Semantic dish search (Wave S): local embeddings + pgvector.
//!
//! Architecture: a small Ollama sidecar on the deployment host embeds
//! product text and queries (`EMBEDDINGS_URL`, default
//! `http://127.0.0.1:11434`, model `EMBEDDINGS_MODEL`, default
//! `all-minilm` — 384 dims, ~45 MB, CPU-friendly). When the sidecar
//! is absent the search endpoint degrades to the trigram path — the
//! feature is additive by construction.
//!
//! The query path embeds one text per request and degrades to `None` when
//! the sidecar is absent; the catalog side (filling `products.embedding`)
//! is the `ecom_worker::embedding_backfill` worker, which batches and
//! validates what it stores. The shared pieces — what text a product is,
//! and whether a vector is storable in `vector(384)` — live in
//! `ecom_core::embedding` so the two paths cannot drift.

use ecom_core::embedding::{DEFAULT_EMBEDDING_MODEL, DEFAULT_SIDECAR_URL};
use serde::Deserialize;
use std::time::Duration;

/// The text a product is embedded as — shared with the backfill worker so
/// query-time and catalog-time embeddings describe the same thing.
pub use ecom_core::embedding::product_embedding_text;

#[derive(Debug, Deserialize)]
struct OllamaEmbedResponse {
    embedding: Vec<f64>,
}

/// Embed text via the local Ollama sidecar. `None` = embeddings
/// unavailable (sidecar down / not configured) — callers fall back to
/// trigram.
pub async fn embed(client: &reqwest::Client, text: &str) -> Option<Vec<f64>> {
    let base = std::env::var("EMBEDDINGS_URL").unwrap_or_else(|_| DEFAULT_SIDECAR_URL.into());
    let model =
        std::env::var("EMBEDDINGS_MODEL").unwrap_or_else(|_| DEFAULT_EMBEDDING_MODEL.into());
    let resp = client
        .post(format!("{base}/api/embeddings"))
        .timeout(Duration::from_secs(10))
        .json(&serde_json::json!({ "model": model, "prompt": text }))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let parsed: OllamaEmbedResponse = resp.json().await.ok()?;
    if parsed.embedding.is_empty() {
        None
    } else {
        Some(parsed.embedding)
    }
}

#[cfg(test)]
mod tests {
    use super::product_embedding_text;

    #[test]
    fn product_text_is_built_by_the_shared_helper() {
        // The builder itself is tested in ecom-core (name weighted twice,
        // absent fields tolerated). What matters HERE is that the query path
        // and the backfill worker call the same function — a duplicated
        // builder is how a catalog ends up embedded differently from how it
        // is queried.
        let t = product_embedding_text("Chicken Katsu Curry", Some("Japanese"), None);
        assert!(t.starts_with("Chicken Katsu Curry Chicken Katsu Curry"));
        assert!(t.contains("Japanese"));
    }
}
