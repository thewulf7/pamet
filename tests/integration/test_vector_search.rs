//! Integration test for User Story 1 (T012, feature 009): a stored memory
//! is found by a genuine paraphrase/synonym query (zero shared literal
//! words with the stored text — this is the whole point of the real
//! embedder, not something the old hashed bag-of-words placeholder or a
//! keyword search could ever satisfy), and an unrelated memory is not
//! ranked ahead of it. Verified empirically against the real model before
//! being hardcoded here, not guessed.

use pamet::{Interaction, Store};

#[test]
fn genuine_paraphrase_finds_the_memory_and_unrelated_memory_is_not_ranked_ahead() {
    let store = Store::open_in_memory().unwrap();
    pamet::remember(
        &store,
        &Interaction {
            source_id: "t".into(),
            text: "The espresso machine in the break room stopped working.".into(),
            explicit_remember: true,
        },
    )
    .unwrap();
    pamet::remember(
        &store,
        &Interaction {
            source_id: "t".into(),
            text: "Quarterly revenue grew twelve percent year over year.".into(),
            explicit_remember: true,
        },
    )
    .unwrap();

    // Genuine paraphrase: "coffee maker"/"broken" share zero literal words
    // with "espresso machine"/"stopped working" — a keyword-literal search
    // would miss this entirely (spec.md's whole reason for existing).
    let result = pamet::recall(&store, "our coffee maker is broken", None).unwrap();

    assert!(
        !result.items.is_empty(),
        "a genuine paraphrase query (US1/AC1) must still find the memory"
    );
    assert!(
        result.items[0].content.contains("espresso"),
        "the paraphrase-matched memory must rank first, got: {:?}",
        result.items.iter().map(|i| &i.content).collect::<Vec<_>>()
    );
    assert!(
        !result.items.iter().any(|i| i.content.contains("revenue")),
        "the unrelated memory must not be returned ahead of (or at all \
         alongside) the relevant one (US1/AC2)"
    );
}
