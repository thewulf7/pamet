# Pamet

An open, learnable memory layer for AI agents (see `what-we-could-build-overview.md`).

This repo implements:
- **Feature 001: Memory Store MVP** — rule-based write decisions
  (store/merge/supersede/skip/review), hybrid retrieval (vector + keyword, fused with RRF), and
  full outcome logging. No learned component yet, by design (Constitution Principle III).
- **Feature 002: Consolidation & Eval Harness** — a "sleep" pass that clusters near-duplicate
  memories into reviewed summaries, flags contradictions, and an eval harness that scores
  Pamet (and optionally Hindsight, as a baseline) against a fixed probe set.
- **Feature 003: Production-Grade Storage Backend** — an optional Postgres+pgvector backend
  (behind the `postgres-backend` Cargo feature) for genuine concurrent connections, alongside
  the unchanged embedded SQLite backend as a permanent offline/sovereign fallback, plus a
  `pamet migrate` subcommand to move an existing store onto it.
- **Feature 004: Hindsight → Pamet Migration + Comparison** — (behind the `baseline-hindsight`
  Cargo feature) a real `remember()`-path migration from a live Hindsight bank
  (`pamet import-hindsight`, resumable via a side-SQLite ledger so write-policy decisions apply
  to migrated data exactly as they would to a live write) and a quality/speed comparison harness
  against the real corpus (`pamet compare-hindsight`). Run against real production data, this
  is what surfaced feature 005's bug.
- **Feature 005: Fix Pamet's Write-Policy Scan** — feature 004's real migration run exposed
  genuine superlinear (effectively quadratic) write cost on topically-overlapping real data: the
  near-duplicate scan compared every write candidate against every active item via exact cosine
  similarity. Fixed with a keyword-index pre-filter (`candidate_items()`, reusing the existing
  BM25-style index) before the exact scan, verified flat-cost on both the real corpus and a
  dedicated regression test, on both the SQLite and Postgres backends, without changing any
  write-policy decision threshold (Constitution Principle III: rules untouched, only the
  candidate set narrows).
- **Feature 006: Memory Pipeline Quality** — five real-world quality issues fixed and two
  correctness bugs caught and patched through the speckit converge loop:
  - *Prefetch noise*: a stop-word gate (`_filter_prefetch_query`) drops noise-only queries
    before the subprocess call; < 3 signal tokens → no recall attempt.
  - *Missing assistant-turn retention*: `sync_turn()` now writes `assistant_content` (≤ 2 000
    chars) through the same `remember` path as user messages, subject to the same low-value gate.
  - *Inaccessible review queue*: `pamet review list --limit N` now shows enriched output
    (summary preview, source count, `cluster_id`); `review approve-cluster <id>` and
    `review skip-cluster <id>` resolve whole clusters in one command (287 ms on an 18K-member
    cluster).
  - *Unconfigurable prefetch budget*: `plugins.pamet.prefetch_budget` in Hermes `config.yaml`
    (default 5; `0` disables prefetch entirely).
  - *`cluster_members(summary_item_id)` index*: added to schema so enriched list queries use a
    covering index instead of a full scan.
  - *Bug fix*: `resolve_cluster_items` used a non-DISTINCT JOIN, causing N-1 spurious
    `NotPending` errors on any cluster with > 1 member — fixed with `SELECT DISTINCT`.
  - *Dead code removal*: five dormant Postgres branches in `review.rs` removed; that file is
    now SQLite-only (the rest of the codebase keeps the `postgres-backend` feature flag).
- **Feature 009: Real Semantic Memory Search** — replaces the MVP's interim hashed
  bag-of-words embedding with a real, frozen, local sentence-embedding model
  (`all-MiniLM-L6-v2` via `ort`/ONNX Runtime, 384-dim) and replaces the brute-force
  cosine-similarity scan with `sqlite-vec`'s native `vec0` KNN index. One-time setup:
  `pamet embedding fetch-model` downloads and checksum-verifies the model into
  `~/.cache/pamet/models/` (the only command in this CLI that touches the network —
  idempotent, safe to re-run). Existing stores need `pamet embedding backfill` once
  to re-derive real embeddings for pre-existing rows (idempotent, resumable,
  event-sourced — each backfilled item emits an `embedding_backfilled` event, so a
  replay from the event log never re-runs the model). Real measured numbers against
  this project's own ~27,000-item live store: backfill took ~12 minutes
  (~27ms/item), zero items lost; `recall()` latency grew sub-linearly from
  ~17ms (hundreds of items) to ~54ms (26,826 items) — see
  `specs/009-local-embedding-search/spec.md`'s Results section for the full numbers.

## Build & run

```sh
cargo build --release
cargo test

# One-time setup for the real local embedding model (feature 009) — the only
# command here that touches the network; safe to re-run, idempotent.
./target/release/pamet --db ~/.hermes/pamet/memory.db embedding fetch-model

# Optional: Postgres+pgvector backend (default build stays fully offline/dependency-free)
cargo build --release --features postgres-backend
cargo test --release --features postgres-backend   # needs PAMET_TEST_POSTGRES_URL reachable

# Optional: Hindsight migration + comparison tooling
cargo build --release --features baseline-hindsight
```

### Docker

```sh
docker build -t pamet .
docker volume create pamet-data   # persists the SQLite store across container runs

docker run --rm -v pamet-data:/data pamet --db /data/pamet.db remember \
  --text "a fact" --explicit-remember
docker run --rm -v pamet-data:/data pamet --db /data/pamet.db recall --query "a fact"
```

`pamet` is a CLI, not a server — there's nothing to "start"; each `docker run` is one command
against the store in the named volume. Build in extra capability with `--build-arg
FEATURES=postgres-backend,mcp,baseline-hindsight` (comma-separated, passed straight to `cargo
build --features`). `docker-compose.yml` wraps the same image for `docker compose run --rm pamet
...`.

Selecting a backend is a `--db` value, not a code change: a file path (or `:memory:`) uses the
embedded SQLite store exactly as before; a `postgres://`/`postgresql://` URL (postgres-backend
build only) uses Postgres. See `specs/003-postgres-storage-backend/quickstart.md` for a full
runnable walkthrough (consolidation under live load, migrating an existing store, offline mode,
scale, and cross-backend eval parity) with real observed output.

Test suite layout (`tests/`):
- `unit/` — pure logic (write-policy thresholds, RRF fusion math).
- `contract/` — library API contracts (`remember`/`recall`/`report_outcome`/`export_log`).
- `integration/` — library-level multi-step scenarios (write policy sequence, hybrid retrieval,
  outcome logging, tombstone, event-log replay/rebuild equivalence, Postgres scale).
- `smoke/` — fast process-level sanity check that the compiled `pamet` binary starts and a basic
  remember→recall roundtrip works (`cargo test --test smoke`).
- `e2e/` — process-level run of the real CLI binary through all of quickstart.md's scenarios plus
  forget/tombstone, consolidation, Postgres concurrency, and migration
  (`cargo test --test e2e_cli`, plus the feature-gated `e2e_postgres_concurrency`/`e2e_migration`).

See `specs/001-memory-store-mvp/quickstart.md` for feature 001's validation scenarios (write a
memory, retrieve it, attach outcome feedback, export the log) and
`specs/003-postgres-storage-backend/quickstart.md` for the Postgres backend's.

## Using it / connecting a real agent

See **`docs/GUIDE.md`** for the full launch guide: CLI reference, wiring the MCP server
(`pamet-mcp`, built with `--features mcp`) into Claude Code, and a reproducible walkthrough
proving cross-session memory actually works (with the gotchas we hit getting a clean comparison
against a true no-memory baseline).

## Spec-kit artifacts

- `.specify/memory/constitution.md` — project principles and governance.
- `specs/001-memory-store-mvp/` — spec, plan, research, data model, contracts, tasks, quickstart
  for the initial feature.
- `specs/002-consolidation-eval-harness/` — same artifact set for consolidation + eval harness.
- `specs/003-postgres-storage-backend/` — same artifact set for the Postgres backend + migration.
- `specs/004-hindsight-pamet-memory-migration/` — same artifact set for the Hindsight migration
  and comparison harness.
- `specs/005-fix-pamet-write/` — same artifact set for the write-policy pre-filter fix.
- `specs/006-memory-pipeline-quality/` — same artifact set for the pipeline quality improvements
  (feature 006, v0.6.0).
- `specs/008-deterministic-gram-model/` — same artifact set for the deterministic n-gram
  consolidation-summary model.
- `specs/009-local-embedding-search/` — same artifact set for the real local embedding model +
  `sqlite-vec` search (see its `spec.md` Results section for real measured SC-001..SC-005
  numbers against this project's own live store).
