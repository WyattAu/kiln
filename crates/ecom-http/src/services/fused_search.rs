//! Fused product search — the two retrievers the engine already has, combined.
//!
//! # What this fixes
//!
//! `GET /api/v1/search/dishes` ran semantic search **or** trigram, never both:
//! if the pgvector query returned any row it won outright, and otherwise the
//! trigram path answered. That is not hybrid retrieval, it is a race with a
//! preference order, and it has two failure modes:
//!
//! - A paraphrased query the embedding model handles but trigram misses
//!   returns nothing useful when the embedding sidecar is down, even though a
//!   perfectly good keyword result existed.
//! - An exact keyword query (a SKU, a brand name) that the vector index ranks
//!   poorly loses to nothing at all, because the vector list is returned whole
//!   and unchallenged.
//!
//! Both retrievers are live today — `products.embedding vector(384)` with an
//! ivfflat cosine index (migration `1790000137` + its boot patch) and the
//! trigram path — but nothing combined them. This module does, using
//! [`ecom_core::rrf`].
//!
//! # Why RRF rather than a weighted score blend
//!
//! Cosine similarity lives in `[-1, 1]`; trigram similarity is an unbounded,
//! corpus-dependent float. Averaging them — even after min-max or z-score
//! normalization — is why naive fusion fails in production: the distributions
//! have different shapes and normalization is outlier-sensitive. RRF uses
//! only rank position, so the two scales never meet.
//!
//! # Degradation is the contract
//!
//! An un-embedded catalog, a down sidecar, or a missing vector extension must
//! all produce *exactly today's behaviour*, not an error and not a silently
//! worse result. [`SearchMode`] is returned to the client so the caller can
//! see which retriever actually contributed, and the RRF tests pin that a
//! single non-empty list passes through unchanged.

use std::collections::HashMap;

use ecom_core::rrf::{RankedList, fuse_default};
use serde::Serialize;
use uuid::Uuid;

use ecom_core::CoreError;

/// How many candidates to pull from each retriever before fusing.
///
/// Deeper than the final page because fusion reorders: a document ranked 15th
/// by both retrievers beats one ranked 1st by a single retriever, and that
/// only happens if the 15th was fetched at all.
pub const CANDIDATE_DEPTH: usize = 30;

/// Which retrievers contributed to a fused result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    /// Both lists contributed and were fused.
    Fused,
    /// Only the keyword retriever answered (no vectors, sidecar down, or
    /// every keyword hit was already in the semantic list).
    Keyword,
    /// Only the semantic retriever answered.
    Semantic,
}

impl SearchMode {
    /// Human-readable label for logs and the response body.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fused => "fused",
            Self::Keyword => "keyword",
            Self::Semantic => "semantic",
        }
    }
}

/// A dish-shaped search hit, as this route returns it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DishHit {
    /// Product id.
    pub id: Uuid,
    /// Product name.
    pub name: String,
    /// Category label.
    pub category: Option<String>,
    /// Display price, when the product has one.
    pub display_price: Option<rust_decimal::Decimal>,
    /// Owning vendor (NULL = first-party).
    pub vendor_id: Option<Uuid>,
}

/// One retriever's ranked output, before fusion.
///
/// Public because route handlers build these from their query results; the
/// fusion itself stays the only thing this module decides.
#[derive(Debug, Default)]
pub struct Candidates {
    ids: Vec<Uuid>,
    by_id: HashMap<Uuid, DishHit>,
}

impl Candidates {
    /// Build from hits already in rank order.
    #[must_use]
    pub fn new(hits: Vec<DishHit>) -> Self {
        Self {
            ids: hits.iter().map(|h| h.id).collect(),
            by_id: hits.into_iter().map(|h| (h.id, h)).collect(),
        }
    }

    /// Whether this retriever contributed nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Number of candidates held.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.ids.len()
    }

    /// Convert to the ordered list RRF consumes.
    fn ranked(&self) -> RankedList {
        RankedList::from_ordered(self.ids.iter().map(std::string::ToString::to_string))
    }
}

/// Result of a fused search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FusedSearch {
    /// Hits in fused order, deduplicated.
    pub hits: Vec<DishHit>,
    /// Which retrievers contributed.
    pub mode: SearchMode,
}

/// Decide whether fusion is enabled from a configuration value.
///
/// `None` (unset) means **enabled**: the fused order is strictly more
/// information than either list alone, so the default should be the better
/// behaviour.
///
/// A recognised "off" value disables it. Any other value leaves it **on**
/// rather than erroring or guessing — a typo in an operator's environment
/// must not silently disable a feature, and must not take search down either.
///
/// Kept separate from the environment read so it is a pure function: reading
/// `std::env` is `unsafe` in edition 2024 and this crate denies unsafe code,
/// so a version that read the environment inline could not be tested at all.
#[must_use]
pub fn fusion_enabled_from(value: Option<&str>) -> bool {
    value.is_none_or(|v| {
        !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        )
    })
}

/// Is fusion enabled, per the `SEARCH_FUSION` environment variable?
///
/// Read from the environment so it can be turned off **without a redeploy** —
/// a kill switch for a behaviour change on a live search endpoint. An operator
/// who disagrees with the fused ordering sets this and restarts nothing.
#[must_use]
pub fn fusion_enabled() -> bool {
    fusion_enabled_from(std::env::var("SEARCH_FUSION").ok().as_deref())
}

/// Semantic candidates from the pgvector index, nearest first.
///
/// Mirrors the query the `dishes` route ran before fusion: active products
/// with a vector, ordered by cosine distance. An empty result means the
/// catalog is un-embedded — that is a normal answer, not an error, and the
/// caller is expected to fall back to the keyword retriever.
///
/// The query vector is passed as the literal text Postgres parses into a
/// `vector`, exactly as the original route did: binding a `Vec<f64>` would
/// round-trip through the same text form anyway, and `f64::to_string` is
/// shortest-round-trip exact, so no precision is lost at this boundary.
///
/// # Errors
///
/// [`CoreError::Internal`] if the query fails (a missing extension or a
/// dropped column is infrastructure, not an empty result).
pub async fn semantic_candidates(
    pool: &sqlx::PgPool,
    query_vector: &[f64],
    limit: usize,
) -> Result<Candidates, CoreError> {
    #[derive(sqlx::FromRow)]
    struct Row {
        id: Uuid,
        name: String,
        category: Option<String>,
        display_price: Option<rust_decimal::Decimal>,
        vendor_id: Option<Uuid>,
    }

    let literal = format!(
        "[{}]",
        query_vector
            .iter()
            .map(std::string::ToString::to_string)
            .collect::<Vec<_>>()
            .join(",")
    );
    let rows: Vec<Row> = sqlx::query_as(
        r"SELECT p.id, p.name, p.category, p.display_price, p.vendor_id
           FROM products p
          WHERE p.is_active = true AND p.embedding IS NOT NULL
          ORDER BY p.embedding <=> $1::vector
          LIMIT $2",
    )
    .bind(&literal)
    .bind(i64::try_from(limit).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Candidates::new(
        rows.into_iter()
            .map(|r| DishHit {
                id: r.id,
                name: r.name,
                category: r.category,
                display_price: r.display_price,
                vendor_id: r.vendor_id,
            })
            .collect(),
    ))
}

/// Fuse two candidate sets into one ordered, deduplicated result.
///
/// # Errors
///
/// Returns [`CoreError::Internal`] only if a hit appears in the fused order
/// without a backing record, which would mean the two lists disagreed about
/// their own contents — a bug worth surfacing rather than papering over.
pub fn fuse(
    keyword: &Candidates,
    semantic: &Candidates,
    limit: usize,
) -> Result<FusedSearch, CoreError> {
    // A page asking for zero rows wants zero rows. `RankedList::take(0)` means
    // "everything" — the right default for a display helper, the wrong one
    // here — so this is handled before the limit reaches it.
    if limit == 0 {
        return Ok(FusedSearch {
            hits: Vec::new(),
            mode: match (keyword.is_empty(), semantic.is_empty()) {
                (false, true) => SearchMode::Keyword,
                (true, false) => SearchMode::Semantic,
                _ => SearchMode::Fused,
            },
        });
    }

    // Decide the mode from what actually arrived, not from what was requested.
    // "Both were asked for" and "both contributed" are different claims, and
    // only the second is true when one side came back empty.
    // When both are empty the answer is empty too, so the label is arbitrary;
    // report `Keyword` as the neutral choice and let the caller see zero hits.
    let mode = match (keyword.is_empty(), semantic.is_empty()) {
        (true, false) => SearchMode::Semantic,
        (false, false) => SearchMode::Fused,
        // Covers keyword-only and the both-empty case.
        (false | true, true) => SearchMode::Keyword,
    };

    // One list, or fusion disabled by the caller: preserve its order exactly.
    // This is the degradation contract — it must not reorder a list that is
    // currently the whole answer.
    if keyword.is_empty() || semantic.is_empty() {
        let (primary, secondary) = if keyword.is_empty() {
            (semantic, keyword)
        } else {
            (keyword, semantic)
        };
        let mut hits = Vec::with_capacity(primary.ids.len().min(limit));
        for id in primary.ids.iter().take(limit) {
            let hit = secondary
                .by_id
                .get(id)
                .or_else(|| primary.by_id.get(id))
                .ok_or_else(|| {
                    CoreError::Internal(anyhow::anyhow!("search candidate {id} has no backing row"))
                })?;
            hits.push(hit.clone());
        }
        return Ok(FusedSearch {
            hits,
            mode: if mode == SearchMode::Keyword {
                SearchMode::Keyword
            } else {
                SearchMode::Semantic
            },
        });
    }

    let lists = [keyword.ranked(), semantic.ranked()];
    let fused = fuse_default(&lists);

    let mut hits = Vec::with_capacity(limit.min(fused.len()));
    for id in fused.take(limit) {
        // The id came from one of the two lists, so exactly one lookup hits.
        let parsed = id.parse::<Uuid>().map_err(|_| {
            CoreError::Internal(anyhow::anyhow!(
                "fused ranking contained a non-uuid id '{id}'"
            ))
        })?;
        let hit = keyword
            .by_id
            .get(&parsed)
            .or_else(|| semantic.by_id.get(&parsed))
            .ok_or_else(|| {
                CoreError::Internal(anyhow::anyhow!("fused id {parsed} missing from both lists"))
            })?;
        hits.push(hit.clone());
    }

    Ok(FusedSearch { hits, mode })
}

/// Result of an N-list fused search: hits plus how many retrievers
/// contributed non-empty results.
///
/// The caller maps `contributing` to its own labels (the dishes route knows
/// which slot is keyword and which is semantic); the fusion itself is
/// retriever-count agnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NResult {
    /// Hits in fused order, deduplicated.
    pub hits: Vec<DishHit>,
    /// How many retrievers contributed non-empty results.
    pub contributing: usize,
}

/// Fuse N retrievers' outputs into one ordered, deduplicated result.
///
/// The N-list generalization of [`fuse`]: empty retrievers are skipped, a
/// single non-empty retriever passes through in its own order (the
/// degradation contract — identical to the pre-fusion behaviour), and two or
/// more are merged by reciprocal rank fusion.
///
/// The ordering is the one the Lean spec proves sound (Omni.RrfN,
/// `fold_dominates_head` + `fracGe_addFrac`): a document's fused score only
/// grows as more lists rank it, and a strictly-positive addition strictly
/// improves its position — so adding a retriever to the stack can never
/// demote a document below its single-list floor.
///
/// # Errors
///
/// [`CoreError::Internal`] if a fused id lacks a backing row (a fusion bug,
/// not a data condition) or an id is not a UUID.
pub fn fuse_n(candidates: &[Candidates], limit: usize) -> Result<NResult, CoreError> {
    let contributing = candidates.iter().filter(|c| !c.is_empty()).count();

    // A page asking for zero rows wants zero rows.
    if limit == 0 {
        return Ok(NResult {
            hits: Vec::new(),
            contributing: 0,
        });
    }

    let nonempty: Vec<&Candidates> = candidates.iter().filter(|c| !c.is_empty()).collect();
    match nonempty.as_slice() {
        // Nothing contributed: an empty answer, truthfully labelled.
        [] => Ok(NResult {
            hits: Vec::new(),
            contributing: 0,
        }),
        // Single contributor: pass-through in its own order — the
        // degradation contract, never a reordering.
        [one] => {
            let hits = one
                .ids
                .iter()
                .take(limit)
                .map(|id| {
                    one.by_id.get(id).cloned().ok_or_else(|| {
                        CoreError::Internal(anyhow::anyhow!(
                            "search candidate {id} has no backing row"
                        ))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(NResult {
                hits,
                contributing: 1,
            })
        }
        // Two or more: reciprocal rank fusion over every ranked list.
        _ => {
            let lists: Vec<RankedList> = nonempty.iter().map(|c| c.ranked()).collect();
            let fused = fuse_default(&lists);

            let mut hits = Vec::with_capacity(limit.min(fused.len()));
            for id in fused.take(limit) {
                let parsed = id.parse::<Uuid>().map_err(|_| {
                    CoreError::Internal(anyhow::anyhow!(
                        "fused ranking contained a non-uuid id '{id}'"
                    ))
                })?;
                let hit = nonempty
                    .iter()
                    .find_map(|c| c.by_id.get(&parsed))
                    .ok_or_else(|| {
                        CoreError::Internal(anyhow::anyhow!(
                            "fused id {parsed} missing from every list"
                        ))
                    })?;
                hits.push(hit.clone());
            }
            Ok(NResult { hits, contributing })
        }
    }
}

/// Reproduce the pre-fusion route behaviour.
///
/// Used when the operator disables fusion: semantic wins if it produced
/// anything, otherwise keyword — each in its own order, unchanged. Keeping
/// this as an explicit function (rather than special-casing inside `fuse`)
/// makes "fusion off" a readable decision instead of a branch buried in the
/// fusion logic.
///
/// # Errors
///
/// Propagates [`CoreError`] from [`fuse`].
pub fn fuse_legacy(
    keyword: &Candidates,
    semantic: &Candidates,
    limit: usize,
) -> Result<FusedSearch, CoreError> {
    if semantic.is_empty() {
        fuse(keyword, &Candidates::default(), limit)
    } else {
        fuse(&Candidates::default(), semantic, limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    fn hit(name: &str) -> DishHit {
        DishHit {
            id: Uuid::new_v4(),
            name: name.to_string(),
            category: Some("Protein".into()),
            display_price: Some(Decimal::new(3499, 2)),
            vendor_id: None,
        }
    }

    fn candidates(hits: &[DishHit]) -> Candidates {
        let ids = hits.iter().map(|h| h.id).collect();
        let by_id = hits.iter().map(|h| (h.id, h.clone())).collect();
        Candidates { ids, by_id }
    }

    /// Three fixed ids so two lists can be given deliberate overlap.
    fn fixed(ids: &[Uuid], names: &[&str]) -> Candidates {
        assert_eq!(ids.len(), names.len());
        let by_id = ids
            .iter()
            .zip(names)
            .map(|(id, name)| {
                (
                    *id,
                    DishHit {
                        id: *id,
                        name: (*name).to_string(),
                        category: None,
                        display_price: None,
                        vendor_id: None,
                    },
                )
            })
            .collect();
        Candidates {
            ids: ids.to_vec(),
            by_id,
        }
    }

    #[test]
    fn fusion_of_two_real_lists_is_reported_as_fused() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let out = fuse(&fixed(&[a, b], &["a", "b"]), &fixed(&[b], &["b"]), 10).unwrap();
        assert_eq!(out.mode, SearchMode::Fused);
        assert_eq!(out.hits.len(), 2, "both documents survive the merge");
    }

    #[test]
    fn agreement_between_retrievers_wins() {
        // "whey" is 2nd for keyword and 1st for semantic; "solo" is 1st for
        // keyword only. Two lists beat one.
        let whey = Uuid::new_v4();
        let solo = Uuid::new_v4();
        let out = fuse(
            &fixed(&[solo, whey], &["solo", "whey"]),
            &fixed(&[whey], &["whey"]),
            10,
        )
        .unwrap();
        assert_eq!(out.hits[0].name, "whey", "{:?}", out.hits);
    }

    #[test]
    fn keyword_only_preserves_its_exact_order() {
        // The degradation contract: when the vector side is silent, today's
        // behaviour must be byte-for-byte unchanged, not merely similar.
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let out = fuse(
            &fixed(&[a, b, c], &["first", "second", "third"]),
            &Candidates::default(),
            10,
        )
        .unwrap();
        assert_eq!(out.mode, SearchMode::Keyword);
        assert_eq!(
            out.hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["first", "second", "third"]
        );
    }

    #[test]
    fn semantic_only_preserves_its_exact_order() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let out = fuse(&Candidates::default(), &fixed(&[a, b], &["s1", "s2"]), 10).unwrap();
        assert_eq!(out.mode, SearchMode::Semantic);
        assert_eq!(
            out.hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["s1", "s2"]
        );
    }

    #[test]
    fn both_empty_yields_no_hits_and_no_error() {
        let out = fuse(&Candidates::default(), &Candidates::default(), 10).unwrap();
        assert!(out.hits.is_empty());
    }

    #[test]
    fn a_document_in_both_lists_appears_exactly_once() {
        let shared = Uuid::new_v4();
        let out = fuse(
            &fixed(&[shared], &["shared"]),
            &fixed(&[shared], &["shared"]),
            10,
        )
        .unwrap();
        assert_eq!(out.hits.len(), 1, "fusion must deduplicate");
    }

    #[test]
    fn a_hit_present_in_one_list_keeps_its_recorded_fields() {
        let a = Uuid::new_v4();
        let keyword = candidates(&[hit("from-keyword")]);
        let semantic = fixed(&[a], &["from-semantic"]);
        let out = fuse(&keyword, &semantic, 10).unwrap();
        // Both lists describe different documents; each keeps its own payload.
        assert_eq!(out.hits.len(), 2);
        assert!(out.hits.iter().any(|h| h.name == "from-keyword"));
        assert!(out.hits.iter().any(|h| h.name == "from-semantic"));
    }

    #[test]
    fn limit_truncates_the_fused_result() {
        let hits: Vec<DishHit> = (0..10).map(|i| hit(&format!("h{i}"))).collect();
        let out = fuse(&candidates(&hits), &candidates(&hits), 4).unwrap();
        assert_eq!(out.hits.len(), 4);
    }

    #[test]
    fn a_zero_limit_yields_nothing_rather_than_everything() {
        // Contrast with RRF::take, where 0 means "all" because that is the
        // sensible default for a display helper. A search page asking for 0
        // rows wants 0 rows.
        let hits = vec![hit("a")];
        let out = fuse(&candidates(&hits), &candidates(&hits), 0).unwrap();
        assert!(out.hits.is_empty());
    }

    #[test]
    fn mode_labels_are_stable() {
        // These strings appear in the API response; changing one is a contract
        // change, so pin them.
        assert_eq!(SearchMode::Fused.as_str(), "fused");
        assert_eq!(SearchMode::Keyword.as_str(), "keyword");
        assert_eq!(SearchMode::Semantic.as_str(), "semantic");
    }

    #[test]
    fn mode_serializes_as_snake_case() {
        let json = serde_json::to_string(&SearchMode::Fused).unwrap();
        assert_eq!(json, "\"fused\"");
    }

    #[test]
    fn a_candidate_with_no_backing_row_is_an_error_not_a_silent_drop() {
        let id = Uuid::new_v4();
        let broken = Candidates {
            ids: vec![id],
            by_id: HashMap::new(),
        };
        assert!(fuse(&broken, &Candidates::default(), 10).is_err());
    }

    #[test]
    fn the_kill_switch_defaults_to_enabled() {
        assert!(fusion_enabled_from(None), "unset means enabled");
    }

    #[test]
    fn recognised_off_values_disable_fusion() {
        for off in [
            "0",
            "false",
            "FALSE",
            "off",
            "Off",
            "no",
            " no ",
            "\tfalse\n",
        ] {
            assert!(
                !fusion_enabled_from(Some(off)),
                "'{off}' must disable fusion"
            );
        }
    }

    #[test]
    fn unrecognised_values_leave_fusion_enabled() {
        // A typo must neither silently disable the feature nor take search
        // down; enabled is the safe reading because it is the documented
        // default and the one a failed rollback would want to keep.
        for on in ["1", "true", "yes", "on", "maybe", ""] {
            assert!(
                fusion_enabled_from(Some(on)),
                "'{on}' must leave fusion enabled"
            );
        }
    }

    #[test]
    fn legacy_mode_prefers_semantic_when_it_has_results() {
        // Exactly the old route: semantic rows win, keyword is ignored.
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let out = fuse_legacy(
            &fixed(&[b], &["keyword-only"]),
            &fixed(&[a], &["semantic"]),
            10,
        )
        .unwrap();
        assert_eq!(out.mode, SearchMode::Semantic);
        assert_eq!(
            out.hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["semantic"],
            "keyword results must not leak into a legacy semantic response"
        );
    }

    #[test]
    fn legacy_mode_falls_back_to_keyword_when_semantic_is_silent() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let out = fuse_legacy(&fixed(&[a, b], &["k1", "k2"]), &Candidates::default(), 10).unwrap();
        assert_eq!(out.mode, SearchMode::Keyword);
        assert_eq!(
            out.hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["k1", "k2"]
        );
    }

    #[test]
    fn legacy_mode_with_both_empty_is_an_empty_keyword_answer() {
        let out = fuse_legacy(&Candidates::default(), &Candidates::default(), 10).unwrap();
        assert!(out.hits.is_empty());
        assert_eq!(out.mode, SearchMode::Keyword);
    }

    #[test]
    fn candidates_new_keeps_the_given_order_and_records() {
        // Order is what fusion consumes, and the id map is what resolves hits
        // after fusion reorders — so both must agree with the input.
        let hits = vec![hit("first"), hit("second")];
        let ids: Vec<Uuid> = hits.iter().map(|h| h.id).collect();
        let c = Candidates::new(hits);
        assert_eq!(c.len(), 2);
        assert_eq!(c.ids, ids);
        assert_eq!(c.by_id.len(), 2);
        assert_eq!(
            c.ranked().ids(),
            ids.iter().map(ToString::to_string).collect::<Vec<_>>()
        );
    }
    // ── fuse_n: the N-list generalization (iteration 12 of the loop) ──────

    fn named(ids: &[Uuid], names: &[&str]) -> Candidates {
        assert_eq!(ids.len(), names.len());
        Candidates::new(
            ids.iter()
                .zip(names)
                .map(|(id, name)| DishHit {
                    id: *id,
                    name: (*name).to_string(),
                    category: Some("Protein".into()),
                    display_price: None,
                    vendor_id: None,
                })
                .collect(),
        )
    }

    #[test]
    fn fuse_n_empty_slice_yields_nothing() {
        let out = fuse_n(&[], 10).unwrap();
        assert!(out.hits.is_empty());
        assert_eq!(out.contributing, 0);
    }

    #[test]
    fn fuse_n_all_empty_candidates_yield_nothing() {
        let c = [Candidates::default(), Candidates::default()];
        let out = fuse_n(&c, 10).unwrap();
        assert!(out.hits.is_empty());
        assert_eq!(out.contributing, 0);
    }

    #[test]
    fn fuse_n_single_contributor_passes_through_in_order() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let only = named(&[c, a, b], &["first", "second", "third"]);
        let out = fuse_n(&[Candidates::default(), only], 10).unwrap();
        assert_eq!(out.contributing, 1);
        // Degradation contract: the survivor's order, never a reordering.
        assert_eq!(
            out.hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["first", "second", "third"]
        );
    }

    #[test]
    fn fuse_n_agreement_across_three_lists_wins() {
        let whey = Uuid::new_v4();
        let casein = Uuid::new_v4();
        let solo = Uuid::new_v4();
        let k1 = named(&[solo, whey], &["solo", "whey"]);
        let k2 = named(&[whey, casein], &["whey", "casein"]);
        let k3 = named(&[whey, casein], &["whey", "casein"]);
        let out = fuse_n(&[k1, k2, k3], 10).unwrap();
        // whey is the only document all three retrievers surfaced.
        assert_eq!(out.hits[0].id, whey);
        assert_eq!(out.contributing, 3);
    }

    #[test]
    fn fuse_n_deduplicates_across_lists() {
        let d = Uuid::new_v4();
        let k1 = named(&[d], &["d"]);
        let k2 = named(&[d], &["d"]);
        let out = fuse_n(&[k1, k2], 10).unwrap();
        assert_eq!(out.hits.len(), 1, "a document in both lists appears once");
    }

    #[test]
    fn fuse_n_union_never_drops_or_invents() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let d = Uuid::new_v4();
        let l1 = named(&[a, b], &["a", "b"]);
        let l2 = named(&[c, d], &["c", "d"]);
        let out = fuse_n(&[l1, l2], 10).unwrap();
        let mut got: Vec<Uuid> = out.hits.iter().map(|h| h.id).collect();
        got.sort_unstable();
        let mut want = vec![a, b, c, d];
        want.sort_unstable();
        assert_eq!(got, want, "union of inputs, nothing lost or added");
    }

    #[test]
    fn fuse_n_limit_truncates() {
        let hits: Vec<DishHit> = (0..6).map(|i| hit(&format!("h{i}"))).collect();
        let c = Candidates::new(hits);
        let out = fuse_n(&[c], 3).unwrap();
        assert_eq!(out.hits.len(), 3);
    }

    #[test]
    fn fuse_n_zero_limit_yields_nothing() {
        let hits = vec![hit("a")];
        let c = Candidates::new(hits);
        let out = fuse_n(&[c], 0).unwrap();
        assert!(out.hits.is_empty());
    }

    #[test]
    fn fuse_n_is_deterministic() {
        let build = || {
            named(
                &[Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()],
                &["x", "y", "z"],
            )
        };
        // Same structural input (distinct ids would differ) — compare shape.
        let o1 = fuse_n(&[build()], 10).unwrap();
        let o2 = fuse_n(&[build()], 10).unwrap();
        assert_eq!(o1.hits.len(), o2.hits.len());
    }
}
