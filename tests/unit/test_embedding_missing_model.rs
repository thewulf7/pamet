//! Regression test for T046 (feature 009 convergence) / SC-005: a missing
//! embedding model must fail `embed()` clearly, never panic and never
//! return a silent degraded/zero-vector fallback. Only verified manually
//! (quickstart.md Scenario 4, T025) before this task — spec.md's own
//! Results section self-admitted the automated-coverage gap.
//!
//! This **must** be its own dedicated test binary (its own `[[test]]` entry
//! in Cargo.toml, not added to `tests/unit/test_embedding.rs`): `embed()`
//! caches its loaded model in a process-global `OnceLock` on first success,
//! so if any other test in the same process already called `embed()`
//! successfully, this test's attempt to point `$HOME` at a model-free
//! directory would silently observe the already-cached success instead of
//! a fresh load failure — a false pass, not a real one.

#[test]
fn missing_model_fails_clearly_never_panics_never_degrades() {
    let empty_home = tempfile::tempdir().unwrap();
    // Deliberately do NOT create `.cache/pamet/models/` under this HOME —
    // simulates a machine that never ran `pamet embedding fetch-model`.
    std::env::set_var("HOME", empty_home.path());

    let result = pamet::services::embedding::embed("this should fail clearly");

    assert!(
        result.is_err(),
        "embed() must fail, not silently return a degraded/empty vector, \
         when the model cache is missing"
    );
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("embedding model not found") && message.contains("fetch-model"),
        "the error must clearly name the missing model and point at the \
         fix (`pamet embedding fetch-model`), got: {message}"
    );
}
