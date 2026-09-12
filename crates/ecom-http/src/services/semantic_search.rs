//! Semantic dish search (Wave S): local embeddings + pgvector.
//!
//! Architecture: a small Ollama sidecar on the deployment host embeds
//! product text and queries (`EMBEDDINGS_URL`, default
//! `http://127.0.0.1:11434`, model `EMBEDDINGS_MODEL`, default
//! `all-minilm` — 384 dims, ~45 MB, CPU-friendly). When the sidecar
//! is absent the search endpoint degrades to the trigram path — the
//! feature is additive by construction.

use serde::Deserialize;
use std::time::Duration;

#[derive(Debug, Deserialize)]
struct OllamaEmbedResponse {
    embedding: Vec<f64>,
}

/// Embed text via the local Ollama sidecar. `None` = embeddings
/// unavailable (sidecar down / not configured) — callers fall back to
/// trigram.
pub async fn embed(client: &reqwest::Client, text: &str) -> Option<Vec<f64>> {
    let base = std::env::var("EMBEDDINGS_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".into());
    let model = std::env::var("EMBEDDINGS_MODEL").unwrap_or_else(|_| "all-minilm".into());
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

/// Build the text that gets embedded for a product — name weighted by
/// repetition, then category and description.
#[must_use]
pub fn product_embedding_text(
    name: &str,
    category: Option<&str>,
    description: Option<&str>,
) -> String {
    format!(
        "{} {} {} {}",
        name,
        name,
        category.unwrap_or(""),
        description.unwrap_or("")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_text_weights_the_name() {
        let t = product_embedding_text(
            "Chicken Katsu Curry",
            Some("Japanese"),
            Some("Crispy cutlet with curry sauce"),
        );
        assert!(t.starts_with("Chicken Katsu Curry Chicken Katsu Curry"));
        assert!(t.contains("Japanese"));
        assert!(t.contains("curry sauce"));
    }
}
