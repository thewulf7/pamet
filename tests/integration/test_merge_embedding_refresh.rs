//! Regression test for T048 (feature 009 convergence): `merge_into()`
//! (live write path, `lib.rs`) and its replay mirror in `rebuild.rs` must
//! refresh the merged item's semantic representation to match its current
//! content, not leave it stale at the pre-merge text.
//!
//! Confirmed empirically before the fix: merging "Evgenii is the manager
//! for the payments team" with a 0.996-similar rephrase "Evgenii is the
//! manager of the payments team" left the stored embedding matching the
//! *original* pre-merge text, not the current content — permanently, until
//! the item happened to merge or supersede again.

use pamet::{Decision, Interaction, Store};
use rusqlite::params;

fn stored_embedding(store: &Store, id: &str) -> Vec<f32> {
    let pamet::storage::Backend::Sqlite(conn) = &store.backend else {
        panic!("this test assumes a SQLite-backed store");
    };
    let json: String = conn
        .query_row(
            "SELECT embedding_json FROM memory_items WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap();
    serde_json::from_str(&json).unwrap()
}

#[test]
fn merged_items_embedding_matches_current_content_live_and_after_replay() {
    let original_text = "Evgenii is the manager for the payments team";
    // Different literal text, real cosine similarity 0.996 — well above
    // MERGE_SIMILARITY_THRESHOLD (0.85), so this triggers a genuine
    // Decision::Merge, not Supersede or Review.
    let rephrased_text = "Evgenii is the manager of the payments team";

    let store = Store::open_in_memory().unwrap();
    let d1 = pamet::remember(
        &store,
        &Interaction {
            source_id: "t".into(),
            text: original_text.into(),
            explicit_remember: true,
        },
    )
    .unwrap();
    let id = d1[0].resulting_item_id.clone().unwrap();

    let d2 = pamet::remember(
        &store,
        &Interaction {
            source_id: "t".into(),
            text: rephrased_text.into(),
            explicit_remember: true,
        },
    )
    .unwrap();
    assert_eq!(
        d2[0].decision,
        Decision::Merge,
        "this pair must trigger a genuine merge for the test to be meaningful"
    );

    let correct_embedding = pamet::services::embedding::embed(rephrased_text).unwrap();
    let stale_embedding = pamet::services::embedding::embed(original_text).unwrap();

    let live_embedding = stored_embedding(&store, &id);
    assert_eq!(
        live_embedding, correct_embedding,
        "T048: a merged item's stored embedding must match its current \
         (post-merge) content"
    );
    assert_ne!(
        live_embedding, stale_embedding,
        "T048: a merged item's stored embedding must NOT still match its \
         pre-merge content"
    );

    // Also check memory_items_vec, not just embedding_json.
    let vec_bytes: Vec<u8> = {
        let pamet::storage::Backend::Sqlite(conn) = &store.backend else {
            panic!("this test assumes a SQLite-backed store");
        };
        conn.query_row(
            "SELECT embedding FROM memory_items_vec WHERE item_id = ?1",
            params![&id],
            |r| r.get(0),
        )
        .unwrap()
    };
    use zerocopy::IntoBytes;
    assert_eq!(
        vec_bytes,
        correct_embedding.as_bytes(),
        "T048: memory_items_vec must also reflect the post-merge content"
    );

    // Replay must stay consistent with the live path (Constitution
    // Principle I).
    let replayed = pamet::services::rebuild::rebuild_from_events(&store).unwrap();
    let replayed_embedding = stored_embedding(&replayed, &id);
    assert_eq!(
        replayed_embedding, correct_embedding,
        "T048: replaying the event log must reproduce the same post-merge \
         embedding as the live path, not the stale pre-merge one"
    );
}
