//! Regression test for T045 (feature 009 convergence): `write_policy.rs`'s
//! candidate discovery inherited feature 005's "zero keyword overlap implies
//! zero cosine similarity" shortcut (research.md Decision 3), which was
//! mathematically valid for the old hashed bag-of-words embedder but false
//! for the real sentence embedder this feature introduced. Confirmed
//! empirically before the fix: this exact pair (zero shared literal tokens,
//! real cosine similarity 0.588 — squarely inside the ambiguous-review band)
//! both got `Decision::Store`, silently duplicating the same knowledge as
//! two separate active items. After the fix (candidate discovery unions
//! keyword hits with `vec0`'s own KNN search over the real embedding), the
//! second write must be caught and routed to review, not silently stored.

use pamet::{Decision, Interaction, Store};

#[test]
fn zero_keyword_overlap_near_duplicate_is_caught_not_silently_stored() {
    let store = Store::open_in_memory().unwrap();

    let d1 = pamet::remember(
        &store,
        &Interaction {
            source_id: "t".into(),
            text: "the espresso machine in the break room stopped working".into(),
            explicit_remember: false,
        },
    )
    .unwrap();
    assert_eq!(
        d1[0].decision,
        Decision::Store,
        "the first write of a genuinely novel fact must still store normally"
    );

    // Zero shared literal tokens with the text above (confirmed: real
    // cosine similarity 0.588, inside the ambiguous-review band) — the old
    // keyword-only prefilter would find no keyword hits and skip the
    // similarity scan entirely, falling through to `Decision::Store`.
    let d2 = pamet::remember(
        &store,
        &Interaction {
            source_id: "t".into(),
            text: "our coffee maker is broken".into(),
            explicit_remember: false,
        },
    )
    .unwrap();

    assert_ne!(
        d2[0].decision,
        Decision::Store,
        "a zero-keyword-overlap semantic near-duplicate must not silently \
         fall through to Decision::Store (T045) — got rule {}",
        d2[0].rule_name
    );
    assert_eq!(
        d2[0].decision,
        Decision::Review,
        "real cosine similarity 0.588 sits in the ambiguous-review band \
         (LOW_CONFIDENCE_THRESHOLD..MERGE_SIMILARITY_THRESHOLD), so the \
         correct decision is Review, not Merge or Store"
    );

    // Exactly one active item, not two — the near-duplicate was flagged,
    // not silently added as a second copy of the same knowledge.
    let active: i64 = {
        let pamet::storage::Backend::Sqlite(conn) = &store.backend else {
            panic!("this test assumes a SQLite-backed in-memory store");
        };
        conn.query_row(
            "SELECT COUNT(*) FROM memory_items WHERE tombstoned_at IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        active, 1,
        "the near-duplicate must not silently add a second active item"
    );
}
