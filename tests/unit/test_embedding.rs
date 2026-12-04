//! Unit tests for the real ONNX MiniLM embedder (T006/T008, feature 009).
//! Needs `pamet embedding fetch-model` to have run once on this machine —
//! same requirement every other test in this suite already carries
//! (confirmed via the model cache already being populated for T006's own
//! verification work this session).

use pamet::services::embedding::{cosine_similarity, embed, DIM};

#[test]
fn same_text_always_produces_the_same_vector() {
    let a = embed("The deploy window is Tuesdays.").unwrap();
    let b = embed("The deploy window is Tuesdays.").unwrap();
    assert_eq!(a, b, "identical input must produce a byte-identical vector");
}

#[test]
fn output_is_the_real_384_dimension() {
    let v = embed("any text at all").unwrap();
    assert_eq!(v.len(), DIM);
    assert_eq!(
        DIM, 384,
        "DIM must match memory_items_vec's FLOAT[384] column"
    );
}

#[test]
fn semantically_similar_text_scores_higher_than_unrelated_text() {
    let weather = embed("The weather outside is lovely.").unwrap();
    let sunny = embed("It's so sunny outside!").unwrap();
    let stadium = embed("She drove to the stadium.").unwrap();
    let sim_related = cosine_similarity(&weather, &sunny);
    let sim_unrelated = cosine_similarity(&weather, &stadium);
    assert!(
        sim_related > sim_unrelated,
        "related pair ({sim_related}) must score higher than the unrelated pair ({sim_unrelated})"
    );
}

/// spec.md Edge Case: "What happens when a memory's text is empty or
/// contains no meaningful content once normalized? (Must not crash, and
/// must not pollute search results with a meaningless representation.)"
/// Real measured behavior (not assumed): empty/whitespace-only text
/// produces an all-zero vector, not an error and not a crash.
/// `cosine_similarity()` already handles a zero-norm vector by returning
/// 0.0 (below `retrieval_vector::MIN_SIMILARITY`), so this can never
/// falsely surface as a semantic match against real content — verified
/// directly here, not just inferred from reading `cosine_similarity`'s
/// source.
#[test]
fn empty_text_does_not_crash_and_never_scores_as_a_real_match() {
    let empty = embed("").unwrap();
    assert_eq!(empty.len(), DIM);
    let norm: f32 = empty.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert_eq!(norm, 0.0, "empty text must embed to an all-zero vector");

    let real = embed("The deploy window is Tuesdays.").unwrap();
    assert_eq!(
        cosine_similarity(&empty, &real),
        0.0,
        "a zero-norm vector must never score as similar to real content"
    );
}

#[test]
fn whitespace_only_text_does_not_crash() {
    let v = embed("   \n\t  ").unwrap();
    assert_eq!(v.len(), DIM);
}

#[test]
fn self_similarity_is_approximately_one() {
    let v = embed("a stable, repeatable sentence").unwrap();
    let sim = cosine_similarity(&v, &v);
    assert!(
        (sim - 1.0).abs() < 1e-4,
        "a vector's similarity to itself must be ~1.0, got {sim}"
    );
}
