//! Rule-based write policy (T014, T018, T019). No learned component —
//! Constitution Principle III: rules before learning.

use crate::error::Result;
use crate::models::{Decision, ItemType, MemoryItem};
use crate::services::embedding;
use crate::storage::Store;
use serde_json::json;

/// Fixed, documented thresholds (research.md "Write policy" decision).
pub const MERGE_SIMILARITY_THRESHOLD: f32 = 0.85;
/// T041 (feature 009): **polarity flipped and value lowered** from the
/// original 0.35/"confident supersede when BELOW this" design. That
/// original polarity was a compensating hack for the old hashed-BoW
/// embedder's unreliable similarity scores: low similarity, combined with
/// token-overlap and a contradiction marker, was the diagnostic combination
/// back then, because the embedder itself couldn't be trusted to say "same
/// topic." A real sentence embedder *can* be trusted for that: once it says
/// a candidate is topically related to the best match (sim above this
/// floor) **and** `detect_contradiction()`'s keyword/marker heuristic also
/// fires, that combination is the strong signal it's a genuine correction
/// to the same fact, not an ambiguous case needing review. Real measured
/// values (see tasks.md T041): genuinely distinct topics top out ~0.22;
/// genuine corrections (same fact, new value, explicit marker) score
/// 0.33-0.93 depending on phrasing terseness. 0.30 sits with margin above
/// the distinct-topic ceiling and below the lowest measured genuine-
/// correction score, so `sim >= CONTRADICTION_SIMILARITY_FLOOR` (not `<`,
/// see `evaluate()`) is now the confident-supersede test.
pub const CONTRADICTION_SIMILARITY_FLOOR: f32 = 0.30;
/// T044 (feature 009): lowered from 0.5. Real measured data across 8
/// true-near-duplicate pairs (same fact, varied phrasing, no contradiction
/// marker) and 8 true-distinct-topic pairs (tasks.md T044): near-duplicates
/// score 0.44-0.79; distinct topics top out at 0.22. At the old value
/// (0.5), several genuine near-duplicates (e.g. 0.437, 0.44) scored
/// *below* this floor and so never entered the ambiguous/review band at
/// all — they fell straight through to `Decision::Store` as if they were
/// brand-new, unrelated facts, silently duplicating existing knowledge
/// (a real regression to feature 005's own near-duplicate-merge intent,
/// caused by the real embedder's lower typical similarity for paraphrases
/// vs. the old hashed-BoW placeholder). 0.30 — the same value as
/// `CONTRADICTION_SIMILARITY_FLOOR`, grounded in the same real
/// distinct-vs-related separation — ensures nothing genuinely related
/// ever falls through unflagged again. `MERGE_SIMILARITY_THRESHOLD` is
/// deliberately left at 0.85, NOT lowered to match: the measured
/// near-duplicate range (0.44-0.79) is wide enough that auto-merging
/// anything above a lower bar risks silently merging related-but-distinct
/// facts with no human check — landing them in `Review` instead (safe,
/// reversible, no data loss) is the right outcome until there's strong
/// evidence a lower auto-merge bar is safe.
pub const LOW_CONFIDENCE_THRESHOLD: f32 = 0.30;

pub struct Candidate {
    pub content: String,
    pub item_type: ItemType,
    pub explicit_remember: bool,
}

/// Decide what to do with one candidate against the existing active items.
/// Returns the decision, the name of the rule that fired, the rule inputs
/// (for FR-009 logging), and — if the decision resolves a target — the
/// existing item it should merge into / supersede.
pub struct PolicyOutcome {
    pub decision: Decision,
    pub rule_name: String,
    pub rule_inputs: serde_json::Value,
    pub target_item: Option<MemoryItem>,
    pub contradiction_item: Option<MemoryItem>,
}

/// T014: core rule evaluation. T018: provenance/validation is enforced by
/// the caller (`remember()` in lib.rs), which always supplies a real event id.
pub fn evaluate(store: &Store, candidate: &Candidate) -> Result<PolicyOutcome> {
    let embedding_vec = embedding::embed(&candidate.content)?;
    let active_items = candidate_items(store, candidate, &embedding_vec)?;

    let mut best_match: Option<(f32, MemoryItem)> = None;
    for item in &active_items {
        // T043 (FR-009, spec.md Edge Case): never compare vectors known to
        // come from a different embedding model — only skip when we
        // *know* they differ (both sides tagged, and the tags disagree).
        // An untagged item (`None` — legacy data pre-dating this feature,
        // or not yet backfilled, US3) is not asserted to match; it simply
        // isn't refused either, preserving write_policy's existing
        // behavior for the only-one-model-exists case this project is
        // actually in today. Once a real second model version exists,
        // backfilled old items carry an explicit old id and this guard
        // starts doing real work.
        if let Some(item_model) = &item.embedding_model_id {
            if item_model != embedding::MODEL_ID {
                continue;
            }
        }
        let sim = embedding::cosine_similarity(&embedding_vec, &item.embedding);
        if best_match.as_ref().map(|(s, _)| sim > *s).unwrap_or(true) {
            best_match = Some((sim, item.clone()));
        }
    }

    let novelty = best_match.as_ref().map(|(s, _)| 1.0 - s).unwrap_or(1.0);
    let max_similarity = best_match.as_ref().map(|(s, _)| *s).unwrap_or(0.0);
    let contradicts = detect_contradiction(candidate, best_match.as_ref().map(|(_, i)| i));

    let rule_inputs = json!({
        "max_similarity": max_similarity,
        "novelty": novelty,
        "contradicts": contradicts,
        "explicit_remember": candidate.explicit_remember,
        "merge_threshold": MERGE_SIMILARITY_THRESHOLD,
        "contradiction_floor": CONTRADICTION_SIMILARITY_FLOOR,
    });

    // Rule order mirrors spec FR-002..FR-004 / Acceptance Scenarios 1-5.
    if contradicts {
        if let Some((sim, item)) = &best_match {
            // T041: flipped from `*sim < CONTRADICTION_SIMILARITY_FLOOR` —
            // a real embedder's similarity score is trustworthy, so
            // "topically related (sim >= floor) + explicit contradiction
            // marker" is the confident-supersede signal, not the opposite.
            // See CONTRADICTION_SIMILARITY_FLOOR's doc comment.
            if *sim >= CONTRADICTION_SIMILARITY_FLOOR {
                // Confidently contradicts an existing item -> supersede.
                return Ok(PolicyOutcome {
                    decision: Decision::Supersede,
                    rule_name: "contradiction_supersede".into(),
                    rule_inputs,
                    target_item: Some(item.clone()),
                    contradiction_item: Some(item.clone()),
                });
            }
        }
        // Contradiction detected but not confidently resolved -> review queue.
        return Ok(PolicyOutcome {
            decision: Decision::Review,
            rule_name: "unresolved_contradiction_review".into(),
            rule_inputs,
            target_item: best_match.map(|(_, i)| i),
            contradiction_item: None,
        });
    }

    if max_similarity >= MERGE_SIMILARITY_THRESHOLD {
        return Ok(PolicyOutcome {
            decision: Decision::Merge,
            rule_name: "near_duplicate_merge".into(),
            rule_inputs,
            target_item: best_match.map(|(_, i)| i),
            contradiction_item: None,
        });
    }

    // Ambiguous middle band: similar enough to maybe be the same thing, but
    // not similar enough to confidently merge -> low-confidence review
    // (FR-004), unless the user explicitly asked to remember it verbatim.
    if !candidate.explicit_remember
        && (LOW_CONFIDENCE_THRESHOLD..MERGE_SIMILARITY_THRESHOLD).contains(&max_similarity)
    {
        return Ok(PolicyOutcome {
            decision: Decision::Review,
            rule_name: "ambiguous_similarity_review".into(),
            rule_inputs,
            target_item: best_match.map(|(_, i)| i),
            contradiction_item: None,
        });
    }

    if !candidate.explicit_remember && is_low_value(&candidate.content) {
        return Ok(PolicyOutcome {
            decision: Decision::Skip,
            rule_name: "low_value_skip".into(),
            rule_inputs,
            target_item: None,
            contradiction_item: None,
        });
    }

    Ok(PolicyOutcome {
        decision: Decision::Store,
        rule_name: "novel_store".into(),
        rule_inputs,
        target_item: None,
        contradiction_item: None,
    })
}

/// T002/T003 (feature 005): narrow the near-duplicate candidate set with the
/// existing keyword index before running the expensive exact scan, UNIONED
/// (T045, feature 009) with `vec0`'s own KNN search over the candidate's
/// already-computed embedding. The keyword-only union member is feature
/// 005's original optimization (research.md Decision 1: for the *old*
/// hashed-BoW embedder, a pair scoring above any meaningful cosine
/// threshold necessarily shared tokens, so keyword overlap alone was a safe
/// proxy). That proxy became **false** once this project swapped in a real
/// sentence embedder: two genuine near-duplicates can share zero literal
/// tokens and still score well inside the merge/review bands (confirmed
/// empirically during feature 009's convergence pass — "the espresso
/// machine in the break room stopped working" vs. "our coffee maker is
/// broken", zero shared tokens, real cosine similarity 0.588). The vec0 KNN
/// branch catches exactly that case, sub-linearly (T014's real
/// measurement), without reintroducing the quadratic full-table-scan this
/// prefilter exists to prevent — unlike the old "Decision 3" shortcut, the
/// candidate set is never unconditionally empty just because the keyword
/// index found nothing.
fn candidate_items(
    store: &Store,
    candidate: &Candidate,
    embedding_vec: &[f32],
) -> Result<Vec<MemoryItem>> {
    const PREFILTER_LIMIT: usize = 200;
    const VECTOR_PREFILTER_LIMIT: usize = 50;

    let keyword_hits =
        crate::services::retrieval_keyword::search(store, &candidate.content, PREFILTER_LIMIT)?;
    let vector_hits = crate::services::retrieval_vector::search_by_vector(
        store,
        embedding_vec,
        VECTOR_PREFILTER_LIMIT,
    )?;

    let mut ids: std::collections::HashSet<String> =
        keyword_hits.into_iter().map(|h| h.item_id).collect();
    ids.extend(vector_hits.into_iter().map(|h| h.item_id));

    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let quoted = ids
        .iter()
        .map(|id| format!("'{}'", id.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(",");
    crate::services::memory_items::active_items_where(store, &format!("id IN ({quoted})"))
}

/// Keyword-overlap contradiction heuristic: shares a subject (token overlap)
/// with the best match but diverges enough in wording to not be a near-dup.
/// This stands in for the design docs' NLI/LLM-judge contradiction check —
/// still a hand-written rule, not a learned model (Principle III).
/// `pub(crate)` so the Phase 2 consolidation job (research.md §4) can reuse
/// the exact same heuristic instead of a second one drifting apart from it.
pub(crate) fn detect_contradiction(candidate: &Candidate, best_match: Option<&MemoryItem>) -> bool {
    let item = match best_match {
        Some(i) => i,
        None => return false,
    };
    let cand_tokens: std::collections::HashSet<_> = embedding::tokenize(&candidate.content)
        .into_iter()
        .collect();
    let item_tokens: std::collections::HashSet<_> =
        embedding::tokenize(&item.content).into_iter().collect();
    let shared = cand_tokens.intersection(&item_tokens).count();
    let contradiction_markers = ["actually", "no longer", "instead", "not", "now"];
    let has_marker = contradiction_markers
        .iter()
        .any(|m| candidate.content.to_lowercase().contains(m));
    shared >= 2 && has_marker
}

fn is_low_value(content: &str) -> bool {
    // Too short to be meaningful: fewer than 3 tokens (single words, fragments,
    // bare punctuation survivors like "go", "ml", "pamet", "name=").
    let tokens = embedding::tokenize(content);
    if tokens.len() < 3 {
        return true;
    }
    // All tokens are common filler / chat-speak.
    let low_value_markers = ["lol", "ok", "k", "haha", "hi", "hello"];
    tokens
        .iter()
        .all(|t| low_value_markers.contains(&t.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_token_is_low_value() {
        assert!(is_low_value("pamet"));
        assert!(is_low_value("go"));
        assert!(is_low_value("ml"));
        assert!(is_low_value("name="));
    }

    #[test]
    fn two_tokens_is_low_value() {
        assert!(is_low_value("so what"));
    }

    #[test]
    fn three_tokens_is_not_low_value() {
        assert!(!is_low_value("Evgenii is manager"));
    }

    #[test]
    fn chat_filler_is_low_value() {
        assert!(is_low_value("ok"));
        assert!(is_low_value("lol haha"));
        assert!(is_low_value("hi hello"));
    }

    #[test]
    fn substantive_content_not_low_value() {
        assert!(!is_low_value(
            "Sylvie is the recruiter for requisition 456236"
        ));
    }
}
