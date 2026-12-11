//! Embedding primitives shared by the query path and the backfill worker.
//!
//! Local embeddings power semantic search: a small Ollama sidecar on the
//! deployment host embeds product text and queries. Two callers need the
//! same three things — what text a product *is*, whether a returned vector
//! is storable, and how to hand a vector to pgvector — so they live here
//! rather than in either the HTTP crate or the worker.
//!
//! The defaults and the dimension count are a **single source of truth**:
//! the `products.embedding` column is `vector(384)` (migration
//! `1790000137` + its boot-patch twin), so a vector of any other width is
//! unstorable, and a client that validates before writing turns a
//! mid-backfill pgvector error into one named log line.
//!
//! L0 discipline applies: this module is pure. No HTTP, no database — the
//! transport lives with its caller (the query path embeds one text per
//! request; the backfill worker embeds batches).

/// Dimension of `products.embedding` — all-MiniLM-L6-v2 (the default local
/// sidecar model).
///
/// A vector of any other width is rejected by pgvector at write time;
/// [`validate_embedding`] turns that into an early, named failure instead.
pub const EMBEDDING_DIMS: usize = 384;

/// Default Ollama sidecar URL (`EMBEDDINGS_URL`).
pub const DEFAULT_SIDECAR_URL: &str = "http://127.0.0.1:11434";

/// Default sidecar model (`EMBEDDINGS_MODEL`) — ~45 MB, CPU-friendly.
pub const DEFAULT_EMBEDDING_MODEL: &str = "all-minilm";

/// Why a vector cannot be stored in `products.embedding`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbeddingError {
    /// The sidecar returned a vector whose width is not [`EMBEDDING_DIMS`].
    /// The usual cause is a model swap on the sidecar without a migration —
    /// the vector is unstorable, not merely wrong.
    WrongDimension {
        /// Width actually returned.
        got: usize,
        /// Width the column requires.
        want: usize,
    },
    /// A component was NaN or infinite; pgvector rejects these too, and a
    /// silent NaN poisons cosine distance for every comparison it enters.
    NonFinite {
        /// Index of the offending component.
        index: usize,
    },
}

impl std::fmt::Display for EmbeddingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WrongDimension { got, want } => write!(
                f,
                "embedding is {got} dimensions, the column requires {want} \
                 (sidecar model changed without a migration?)"
            ),
            Self::NonFinite { index } => {
                write!(f, "embedding component {index} is not finite")
            }
        }
    }
}

impl std::error::Error for EmbeddingError {}

/// Build the text that gets embedded for a product — name weighted by
/// repetition, then category and description.
///
/// The name appears twice so it dominates the sentence embedding: dish
/// names ("Katsu Curry") carry more retrieval signal than their blurb.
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

/// Reject a vector that `vector(384)` would refuse, with the reason named.
///
/// Callers run this before the write: pgvector's own error arrives after
/// the round trip and names only the arity, which reads like a database
/// fault in a worker log.
pub fn validate_embedding(v: &[f64], want: usize) -> Result<(), EmbeddingError> {
    if v.len() != want {
        return Err(EmbeddingError::WrongDimension { got: v.len(), want });
    }
    if let Some(index) = v.iter().position(|x| !x.is_finite()) {
        return Err(EmbeddingError::NonFinite { index });
    }
    Ok(())
}

/// Format a vector as a pgvector literal (`[0.1,0.2]`) for `$n::vector`
/// binding.
///
/// Uses Rust's shortest round-trip float formatting, which is exact enough
/// for cosine ranking and avoids the bloat of 17-significant-digit output.
#[must_use]
pub fn to_pgvector_literal(v: &[f64]) -> String {
    let mut out = String::with_capacity(2 + v.len() * 8);
    out.push('[');
    for (i, x) in v.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&x.to_string());
    }
    out.push(']');
    out
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_EMBEDDING_MODEL, DEFAULT_SIDECAR_URL, EMBEDDING_DIMS, EmbeddingError,
        product_embedding_text, to_pgvector_literal, validate_embedding,
    };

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

    #[test]
    fn product_text_tolerates_absent_fields() {
        // Marketplace listings often have no category and no description;
        // the name still carries the signal.
        let t = product_embedding_text("Miso Soup", None, None);
        assert!(t.starts_with("Miso Soup Miso Soup"));
        assert!(!t.contains("None"));
    }

    #[test]
    fn dimension_mismatch_is_named_not_generic() {
        let v = vec![0.0; EMBEDDING_DIMS - 1];
        assert_eq!(
            validate_embedding(&v, EMBEDDING_DIMS),
            Err(EmbeddingError::WrongDimension {
                got: EMBEDDING_DIMS - 1,
                want: EMBEDDING_DIMS,
            })
        );
    }

    #[test]
    fn the_right_dimension_passes() {
        let v = vec![0.1; EMBEDDING_DIMS];
        assert!(validate_embedding(&v, EMBEDDING_DIMS).is_ok());
    }

    #[test]
    fn nan_and_infinity_are_refused_with_their_index() {
        let mut v = vec![0.1; EMBEDDING_DIMS];
        v[7] = f64::NAN;
        assert_eq!(
            validate_embedding(&v, EMBEDDING_DIMS),
            Err(EmbeddingError::NonFinite { index: 7 })
        );
        v[7] = f64::INFINITY;
        assert_eq!(
            validate_embedding(&v, EMBEDDING_DIMS),
            Err(EmbeddingError::NonFinite { index: 7 })
        );
    }

    #[test]
    fn a_dimension_check_runs_before_the_finiteness_check() {
        // A short vector that also contains NaN reports the arity problem:
        // fixing the model is the first thing to try.
        let v = vec![f64::NAN; 8];
        assert!(matches!(
            validate_embedding(&v, EMBEDDING_DIMS),
            Err(EmbeddingError::WrongDimension { .. })
        ));
    }

    #[test]
    fn literal_formatting_is_pgvector_shaped() {
        assert_eq!(to_pgvector_literal(&[0.5, -0.25, 0.0]), "[0.5,-0.25,0]");
        assert_eq!(to_pgvector_literal(&[]), "[]");
    }

    #[test]
    fn the_defaults_are_the_documented_ones() {
        // Both defaults appear in the semantic search module docs and in
        // deployment config; drift here means the sidecar silently changes.
        assert_eq!(DEFAULT_SIDECAR_URL, "http://127.0.0.1:11434");
        assert_eq!(DEFAULT_EMBEDDING_MODEL, "all-minilm");
        assert_eq!(EMBEDDING_DIMS, 384);
    }
}
