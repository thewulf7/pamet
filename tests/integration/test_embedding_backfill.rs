//! Integration tests for US3's embedding backfill (T017/T018, feature 009):
//! idempotency, zero-item-loss, and byte-for-byte replay-equivalence —
//! same verification discipline `tests/integration/test_gram_replay.rs`
//! established for feature 008's own one-time migration.

use pamet::services::{embedding, embedding_backfill, events};
use pamet::storage::Backend;
use pamet::{Interaction, Store};

/// Reads a `memory_items_vec` row's raw embedding blob back into `Vec<f32>`
/// for byte-for-byte comparison — the inverse of `embedding::upsert_vector_row`'s
/// `zerocopy::IntoBytes` encoding.
fn read_vector_row(store: &Store, item_id: &str) -> Option<Vec<f32>> {
    let Backend::Sqlite(conn) = &store.backend else {
        panic!("this test suite always uses an in-memory sqlite store")
    };
    conn.query_row(
        "SELECT embedding FROM memory_items_vec WHERE item_id = ?1",
        rusqlite::params![item_id],
        |row| row.get::<_, Vec<u8>>(0),
    )
    .ok()
    .map(|bytes| {
        bytes
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    })
}

fn force_stale(store: &Store, item_id: &str) {
    let Backend::Sqlite(conn) = &store.backend else {
        panic!("this test suite always uses an in-memory sqlite store")
    };
    conn.execute(
        "UPDATE memory_items SET embedding_model_id = NULL WHERE id = ?1",
        rusqlite::params![item_id],
    )
    .unwrap();
    conn.execute(
        "DELETE FROM memory_items_vec WHERE item_id = ?1",
        rusqlite::params![item_id],
    )
    .unwrap();
}

#[test]
fn backfill_is_idempotent_and_loses_zero_items() {
    let store = Store::open_in_memory().unwrap();
    let mut ids = Vec::new();
    for text in [
        "The deploy window is Tuesdays.",
        "The on-call engineer is Alice.",
        "The office vending machine code is 1234.",
    ] {
        let decisions = pamet::remember(
            &store,
            &Interaction {
                source_id: "t".into(),
                text: text.into(),
                explicit_remember: true,
            },
        )
        .unwrap();
        ids.push(decisions[0].resulting_item_id.clone().unwrap());
    }

    // Simulate pre-existing data written before this feature shipped.
    for id in &ids {
        force_stale(&store, id);
    }

    let first = embedding_backfill::backfill(&store, 10).unwrap();
    assert_eq!(first.backfilled, 3, "all 3 stale items must get backfilled");
    assert_eq!(first.errors, 0);
    for id in &ids {
        assert!(
            read_vector_row(&store, id).is_some(),
            "item {id} must have a memory_items_vec row after backfill — zero item loss"
        );
    }

    // Idempotent re-run: nothing left to do, nothing double-counted.
    let second = embedding_backfill::backfill(&store, 10).unwrap();
    assert_eq!(
        second.backfilled, 0,
        "re-run must not re-process already-current items"
    );
    assert_eq!(second.already_current, 3);
    assert_eq!(second.errors, 0);

    // Still findable after backfill (US3's own acceptance scenario).
    let result = pamet::recall(&store, "when is the deploy window", None).unwrap();
    assert!(!result.items.is_empty());
}

/// T018/data-model.md: a replayed `memory_items_vec` row must be
/// byte-for-byte identical to the source — the backfill event's payload
/// carries the real vector itself, so replay never re-runs the ONNX model.
#[test]
fn replayed_vector_row_is_byte_for_byte_identical_to_the_source() {
    let store = Store::open_in_memory().unwrap();
    let decisions = pamet::remember(
        &store,
        &Interaction {
            source_id: "t".into(),
            text: "The meeting starts at 3pm.".into(),
            explicit_remember: true,
        },
    )
    .unwrap();
    let item_id = decisions[0].resulting_item_id.clone().unwrap();
    force_stale(&store, &item_id);

    let summary = embedding_backfill::backfill(&store, 10).unwrap();
    assert_eq!(summary.backfilled, 1);
    let source_vector = read_vector_row(&store, &item_id).expect("backfilled row must exist");

    // Sanity: the backfilled vector really is a real, meaningful embedding
    // (384-dim, non-zero, non-degenerate) — NOT a bit-exact comparison
    // against a fresh separate `embed()` call. Real finding from this
    // test's own development: ONNX Runtime's CPU execution provider is
    // not always bit-deterministic *across separate calls* under real
    // thread-pool contention (confirmed empirically: interleaving other
    // embed() calls between two calls on identical text can shift the
    // least-significant digits via floating-point reduction-order
    // variance) — a well-known property of multi-threaded CPU inference,
    // not a bug in this codebase. `embed()` IS deterministic call-to-call
    // in the common case (see `tests/unit/test_embedding.rs`), but relying
    // on exact equality between two *separately invoked* real inferences
    // here would make this test flaky for the wrong reason and would
    // test the wrong thing anyway — T018's real point is replay-from-log
    // fidelity (below), not embed()'s own repeatability (already covered
    // by T008).
    assert_eq!(source_vector.len(), embedding::DIM);
    assert!(source_vector.iter().any(|&x| x != 0.0));

    // Replay from the event log alone (Constitution Principle I) — must
    // never require the model file, never re-run inference.
    let replayed = pamet::services::rebuild::rebuild_from_events(&store).unwrap();
    let replayed_vector = read_vector_row(&replayed, &item_id).expect("replayed row must exist");

    assert_eq!(
        source_vector, replayed_vector,
        "replayed memory_items_vec row must be byte-for-byte identical to the source"
    );

    let events_log = events::export_log(&store, None).unwrap();
    assert!(
        events_log
            .iter()
            .any(|e| e.event_type == "embedding_backfilled"),
        "the backfill must have emitted a real embedding_backfilled event, not just mutated \
         tables directly"
    );
}
