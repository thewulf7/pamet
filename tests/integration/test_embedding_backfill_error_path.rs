//! Regression test for T047 (feature 009 convergence): `embedding_backfill
//! ::backfill()`'s per-item error path (the `errors` counter and the
//! `failed_ids`-exclusion-from-requery fix for the infinite-loop risk found
//! and fixed during T019) had never been exercised by an actual failing
//! item in a test before this — only reasoned about in T019's own notes.
//!
//! This **must** be its own dedicated test binary (its own `[[test]]` entry,
//! not added to `tests/integration/test_embedding_backfill.rs`): `embed()`
//! caches its loaded model in a process-global `OnceLock` on first success,
//! so this test needs a process where the model never loads successfully,
//! for the entire duration — which also means the setup items here cannot
//! be created via `pamet::remember()` (which itself calls `embed()`
//! internally and would succeed before we get a chance to break HOME).
//! Setup items are inserted directly via SQL instead, bypassing `embed()`
//! entirely for the write path, exactly mirroring `force_stale()`'s own
//! pattern in `tests/integration/test_embedding_backfill.rs`.
//!
//! Every item in this test fails to embed (not just one of several) — a
//! stronger version of the same underlying risk T019 fixed: this proves
//! the loop terminates and reports the real error count even at a 100%
//! failure rate, not just a single-bad-item rate.

use pamet::Store;
use rusqlite::params;

fn insert_stale_item(store: &Store, id: &str, content: &str) {
    let event_id =
        pamet::services::events::append_event(store, "write_decision", &serde_json::json!({}))
            .unwrap();
    let pamet::storage::Backend::Sqlite(conn) = &store.backend else {
        panic!("this test assumes a SQLite-backed store");
    };
    conn.execute(
        "INSERT INTO memory_items \
         (id, item_type, content, embedding_model_id, confidence, provenance_event_id, \
          created_at, use_count) \
         VALUES (?1, 'fact', ?2, NULL, 1.0, ?3, ?4, 0)",
        params![id, content, event_id, chrono::Utc::now().to_rfc3339()],
    )
    .unwrap();
}

#[test]
fn every_item_failing_to_embed_still_terminates_and_reports_real_error_count() {
    // Deliberately break the model lookup for this entire process, before
    // anything ever calls `embed()` successfully — the one way to get a
    // real, repeatable `embed()` failure given the OnceLock cache.
    let empty_home = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", empty_home.path());

    let db = tempfile::NamedTempFile::new().unwrap();
    let store = Store::open(db.path().to_str().unwrap()).unwrap();

    insert_stale_item(&store, "item-1", "this item will fail to embed");
    insert_stale_item(&store, "item-2", "so will this one");
    insert_stale_item(&store, "item-3", "and this one too");

    let summary = pamet::services::embedding_backfill::backfill(&store, 500).unwrap();

    assert_eq!(
        summary.errors, 3,
        "all three items must fail to embed (broken model path) and be counted"
    );
    assert_eq!(
        summary.backfilled, 0,
        "nothing can succeed when the model itself cannot load"
    );
    // The real assertion: the function returned at all, rather than
    // looping forever re-selecting the same failed rows (T019's fix).
    // Getting this far in the test proves termination; this is a
    // belt-and-suspenders explicit check on the summary shape too.
    assert_eq!(summary.already_current, 0);
}
