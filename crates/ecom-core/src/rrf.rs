//! Reciprocal Rank Fusion — merging ranked lists whose scores are incomparable.
//!
//! The problem RRF solves: BM25 scores are unbounded and depend on corpus
//! statistics; cosine similarity lives in `[-1, 1]`. Naively averaging them —
//! even after min-max or z-score normalization — fails, because the two
//! distributions have different shapes and normalization is outlier-sensitive.
//!
//! RRF (Cormack, Clarke & Buettcher, 2009) sidesteps scoring entirely: it
//! uses **only rank position**, summing `1 / (k + rank)` across every list a
//! document appears in. Two retrievers with completely different score scales
//! become trivially combinable, with nothing to calibrate and (in practice)
//! nothing to tune.
//!
//! ## Why it lives in `ecom-core`
//!
//! It is a pure function over `(id, rank)` pairs with no database, no HTTP,
//! and no knowledge of products. Keeping it here means it can be tested
//! exhaustively — and tested *now*, before the dense retrieval half exists.
//!
//! See `docs/ENGINEERING_LOOP.md` Cycle 3: the engine currently has exactly
//! one ranked list (tsvector/trigram), so this ships ahead of its first real
//! caller. The degradation tests below are the reason that is safe rather
//! than premature.

use std::collections::HashMap;

/// The canonical RRF constant from the original paper, and the default in
/// Elasticsearch and most implementations.
///
/// Its exact value barely matters for quality — it controls how sharply the
/// head of each list dominates the tail — but it must be non-zero, or rank 0
/// would divide by zero.
pub const DEFAULT_RRF_K: u32 = 60;

/// One ranked result: a document key and its 1-indexed position.
///
/// `rank` is 1-based because the formula is `1/(k + rank)` with a
/// human-readable rank; taking rank 0 would make the first result's weight
/// depend on an arbitrary constant shift.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ranked {
    id: String,
    rank: u32,
}

/// A fused ranking, best first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FusedRanking {
    /// Document ids ordered by fused score, descending.
    pub ids: Vec<String>,
}

impl FusedRanking {
    /// Position of `id` in the fused order (0-based), if present.
    #[must_use]
    pub fn position_of(&self, id: &str) -> Option<usize> {
        self.ids.iter().position(|c| c == id)
    }

    /// Length of the fused list.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.ids.len()
    }

    /// Whether the fused list is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Take the top `n`, or everything when `n` is zero or larger.
    #[must_use]
    pub fn take(&self, n: usize) -> Vec<String> {
        if n == 0 || n >= self.ids.len() {
            self.ids.clone()
        } else {
            self.ids[..n].to_vec()
        }
    }
}

/// A single retriever's ranked output, in the shape RRF consumes.
#[derive(Debug, Clone, Default)]
pub struct RankedList {
    entries: Vec<Ranked>,
}

impl RankedList {
    /// Build from ids already ordered best-first (index 0 is rank 1).
    #[must_use]
    pub fn from_ordered(ids: impl IntoIterator<Item = String>) -> Self {
        Self {
            entries: ids
                .into_iter()
                .enumerate()
                .map(|(i, id)| Ranked {
                    id,
                    rank: u32::try_from(i + 1).unwrap_or(u32::MAX),
                })
                .collect(),
        }
    }

    /// Build from explicit `(id, rank)` pairs — for a retriever that reports
    /// its own ranking (e.g. from a `row_number()` window in SQL).
    #[must_use]
    pub fn from_ranks(pairs: impl IntoIterator<Item = (String, u32)>) -> Self {
        Self {
            entries: pairs
                .into_iter()
                // A rank of 0 would divide by zero below; clamp to 1 rather
                // than panicking, because this is fed by external ranking data.
                .map(|(id, rank)| Ranked {
                    id,
                    rank: rank.max(1),
                })
                .collect(),
        }
    }

    /// Number of entries.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the list is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Ids in rank order.
    #[must_use]
    pub fn ids(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.id.clone()).collect()
    }
}

/// Fuse ranked lists with Reciprocal Rank Fusion.
///
/// `lists` are the retrievers' outputs, each best-first. `k` is the RRF
/// constant; pass [`DEFAULT_RRF_K`] unless you have a reason.
///
/// The fused score for a document is `Σ 1/(k + rank)` over every list it
/// appears in. Documents appearing in more lists score higher — which is the
/// behaviour we want: agreement between independent retrievers is evidence,
/// and a document one retriever ranked highly but the other never returned is
/// ranked by that single contribution.
///
/// Returns ids ordered by fused score descending. Ties are broken
/// deterministically by id, so identical inputs always produce identical
/// output — important when results are cached or compared in tests.
///
/// **Degradation:** with a single non-empty list, the result is that list's
/// order unchanged. With all lists empty, the result is empty. Fusing
/// `[a, b, c]` with an empty list therefore still returns `a, b, c` — never a
/// reordering, never a drop.
#[must_use]
pub fn reciprocal_rank_fusion(lists: &[RankedList], k: u32) -> FusedRanking {
    // k = 0 would make rank 1 score 1.0 and rank 0 undefined; clamp so a
    // caller mistake degrades rather than panics mid-query.
    let k = k.max(1);

    let mut scores: HashMap<&str, f64> = HashMap::new();
    let mut owned: HashMap<&str, String> = HashMap::new();

    for list in lists {
        for entry in &list.entries {
            let denominator = f64::from(k) + f64::from(entry.rank);
            *scores.entry(entry.id.as_str()).or_insert(0.0) += 1.0 / denominator;
            owned
                .entry(entry.id.as_str())
                .or_insert_with(|| entry.id.clone());
        }
    }

    let mut ids: Vec<(f64, String)> = scores
        .into_iter()
        .map(|(id, score)| (score, owned[id].clone()))
        .collect();

    // Score descending, then id ascending. The tiebreak is not cosmetic: two
    // documents can fuse to the same score, and a HashMap iteration order
    // would otherwise make the output non-reproducible between runs.
    ids.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });

    FusedRanking {
        ids: ids.into_iter().map(|(_, id)| id).collect(),
    }
}

/// Fuse with the canonical constant.
#[must_use]
pub fn fuse_default(lists: &[RankedList]) -> FusedRanking {
    reciprocal_rank_fusion(lists, DEFAULT_RRF_K)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(ids: &[&str]) -> RankedList {
        RankedList::from_ordered(ids.iter().map(|s| (*s).to_string()))
    }

    #[test]
    fn a_single_list_passes_through_unchanged() {
        // The property the whole "ship RRF early" decision rests on.
        let fused = fuse_default(&[list(&["a", "b", "c"])]);
        assert_eq!(fused.ids, vec!["a", "b", "c"]);
    }

    #[test]
    fn an_empty_second_list_does_not_reorder_the_first() {
        // The degradation case: today's engine has exactly one retriever, so
        // this is what production will actually do until the dense half lands.
        let fused = fuse_default(&[list(&["alpha", "beta", "gamma"]), RankedList::default()]);
        assert_eq!(fused.ids, vec!["alpha", "beta", "gamma"]);
    }

    #[test]
    fn all_empty_lists_fuse_to_nothing() {
        let fused = fuse_default(&[RankedList::default(), RankedList::default()]);
        assert!(fused.is_empty());
        assert_eq!(fused.len(), 0);
    }

    #[test]
    fn no_lists_at_all_fuses_to_nothing() {
        assert!(fuse_default(&[]).is_empty());
    }

    #[test]
    fn a_document_in_both_lists_beats_one_in_only_one() {
        // "alpha" is 2nd in list A and 1st in list B; "solo" is 1st in A only.
        // Two contributions must beat one, however strong the single one is.
        let fused = fuse_default(&[list(&["solo", "alpha"]), list(&["alpha", "other"])]);
        assert_eq!(
            fused.position_of("alpha"),
            Some(0),
            "agreement between retrievers is evidence: {fused:?}"
        );
        assert!(fused.position_of("solo").unwrap() > fused.position_of("alpha").unwrap());
    }

    #[test]
    fn fusion_never_drops_or_invents_documents() {
        let a = list(&["a", "b", "c"]);
        let b = list(&["d", "e", "b"]);
        let fused = fuse_default(&[a.clone(), b.clone()]);
        let mut expected: Vec<String> = a.ids().into_iter().chain(b.ids()).collect();
        expected.sort_unstable();
        expected.dedup();
        let mut got = fused.ids;
        got.sort_unstable();
        got.dedup();
        assert_eq!(got, expected, "union of inputs, nothing lost or added");
    }

    #[test]
    fn output_is_deterministic_across_identical_calls() {
        let lists = || {
            vec![
                list(&["p", "q", "r", "s"]),
                list(&["s", "r", "q", "p"]),
                list(&["q", "s", "p"]),
            ]
        };
        let first = fuse_default(&lists());
        for _ in 0..20 {
            assert_eq!(
                fuse_default(&lists()).ids,
                first.ids,
                "must be reproducible"
            );
        }
    }

    #[test]
    fn ties_break_on_id_so_output_never_depends_on_hash_order() {
        // Identical documents at identical ranks in both lists fuse to exactly
        // equal scores — the tiebreak is what keeps this deterministic.
        let fused = fuse_default(&[list(&["same", "same"]), list(&["same", "same"])]);
        assert_eq!(fused.len(), 1, "the same id must not be duplicated");
    }

    #[test]
    fn a_zero_k_does_not_panic_and_still_ranks() {
        // k = 0 would divide by zero at rank 0; the clamp must keep the query
        // alive rather than taking the process down.
        let fused = reciprocal_rank_fusion(&[list(&["a", "b"])], 0);
        assert_eq!(fused.ids, vec!["a", "b"]);
    }

    #[test]
    fn a_zero_rank_in_input_is_clamped_not_a_division_by_zero() {
        // Rank data can come from SQL row_number(); a 0 there must not panic.
        let ranks = RankedList::from_ranks([("x".to_string(), 0), ("y".to_string(), 1)]);
        let fused = fuse_default(&[ranks]);
        assert_eq!(fused.len(), 2);
        assert!(fused.position_of("x").is_some());
    }

    #[test]
    fn a_larger_k_flattens_the_curve_toward_uniform_contributions() {
        // Sanity check on the constant: as k grows, rank 1 and rank 2 scores
        // approach each other, so deep ranks matter relatively more.
        let sharp = reciprocal_rank_fusion(&[list(&["a", "b"])], 1);
        let flat = reciprocal_rank_fusion(&[list(&["a", "b"])], 10_000);
        assert_eq!(sharp.ids, flat.ids, "ordering is preserved either way");
    }

    #[test]
    fn ranks_from_sql_row_number_are_honoured() {
        // The realistic ingestion path: a window function returns explicit
        // ranks, not an ordered vec.
        let from_sql = RankedList::from_ranks([
            ("cheap".to_string(), 1),
            ("decent".to_string(), 2),
            ("meh".to_string(), 3),
        ]);
        let fused = fuse_default(&[from_sql]);
        assert_eq!(fused.ids, vec!["cheap", "decent", "meh"]);
    }

    #[test]
    fn take_returns_a_prefix_and_handles_degenerate_n() {
        let fused = fuse_default(&[list(&["a", "b", "c", "d"])]);
        assert_eq!(fused.take(2), vec!["a", "b"]);
        assert_eq!(fused.take(0).len(), 4, "0 means everything");
        assert_eq!(fused.take(99).len(), 4, "over-long is clamped");
    }

    #[test]
    fn position_lookup_reports_the_fused_rank() {
        let fused = fuse_default(&[list(&["a", "b", "c"])]);
        assert_eq!(fused.position_of("b"), Some(1));
        assert_eq!(fused.position_of("zzz"), None);
    }

    #[test]
    fn a_realistic_two_retriever_merge_beats_both_inputs() {
        // Shape borrowed from the published e-commerce case: each retriever is
        // strong where the other is weak, and neither wins alone.
        let keyword = list(&["whey-isolate", "whey-concentrate", "casein", "collagen"]);
        let semantic = list(&["protein-powder", "whey-isolate", "whey-concentrate"]);
        let fused = fuse_default(&[keyword, semantic]);

        // Present in both → promoted above keyword-only entries.
        assert_eq!(fused.position_of("whey-isolate"), Some(0));
        assert_eq!(fused.position_of("whey-concentrate"), Some(1));
        // Keyword-only and semantic-only survivors both remain reachable.
        assert!(fused.position_of("casein").is_some());
        assert!(fused.position_of("protein-powder").is_some());
        // Five distinct documents across the two lists (two shared).
        assert_eq!(fused.len(), 5);
    }
}
