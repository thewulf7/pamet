# Changelog

All notable changes to Pamet are documented here. Format loosely follows
[Keep a Changelog](https://keepachangelog.com/); versions are tagged on `master`.

## [0.7.0] — 2026-12-04

Feature 008: deterministic per-cluster n-gram model for consolidation
summaries. Feature 009: real local semantic embedding + `sqlite-vec` search,
replacing the MVP's hashed bag-of-words placeholder.

### Added
- **Feature 008 — Deterministic Per-Cluster N-gram Model**: consolidation's
  summary generation now builds a real, deterministic n-gram model per
  cluster (`pamet gram generate`/`pamet gram show`) instead of a fixed
  template — same-seed output is byte-for-byte reproducible, never fabricates
  out-of-vocabulary tokens, and stops early rather than inventing content on
  sparse clusters. Fully event-sourced (`cluster_gram_model_built`, replayable
  byte-for-byte on both backends — verified against a real consolidated copy
  of this project's own live store, not just a synthetic fixture).
  **Real bug found and fixed during implementation**: any pre-existing Pamet
  database rejected the new `cluster_gram_model_built` event type outright
  (the `events.event_type` `CHECK` constraint is baked in at table-creation
  time) — fixed with an idempotent schema migration run on every
  `Store::open()`, verified against a real copy of the live 61,908-event
  store.
- **Feature 009 — Real Semantic Memory Search**: replaces the MVP's frozen
  hashed bag-of-words embedding (4096-dim FNV-1a buckets, no real semantic
  content) with a real local sentence-embedding model
  (`all-MiniLM-L6-v2`, 384-dim, via `ort`/ONNX Runtime) and replaces the
  brute-force cosine scan with `sqlite-vec`'s native `vec0` KNN index. One-time
  setup: `pamet embedding fetch-model` (the only command in this CLI that
  touches the network, idempotent). Existing stores get a one-time
  `pamet embedding backfill` to re-derive real embeddings for pre-existing
  rows (idempotent, resumable, event-sourced).
  Real measured numbers against this project's own ~27,000-item live store:
  paraphrase/synonym recall confirmed on genuine zero-shared-word pairs (not
  possible with the old hashed-BoW representation by construction);
  `recall()` latency grew sub-linearly from ~17ms (hundreds of items) to
  ~54ms (26,826 items), versus the old brute-force scan's documented
  ~500ms+ at only 10,000 items; the real live-store backfill took ~9m12s
  with zero items lost (independently verified, not just the command's own
  summary line). Full numbers in `specs/009-local-embedding-search/spec.md`'s
  Results section.

### Fixed
- **Two real correctness bugs found during this feature's own convergence
  passes, both pre-dating feature 009 but only surfaced by swapping in a
  real embedder**:
  - `write_policy.rs`'s write-time near-duplicate/contradiction check
    inherited feature 005's "zero keyword overlap implies zero similarity"
    shortcut, true for the old hashed-BoW embedder but false for a real
    sentence embedder — a genuine zero-shared-word near-duplicate (real
    cosine similarity 0.588) was silently stored as a brand-new fact
    instead of being flagged for review. Fixed by deriving the write-time
    candidate set from `sqlite-vec`'s own KNN search (sub-linear) alongside
    the keyword prefilter.
  - `merge_into()` (and its replay mirror) updated a merged item's content
    and keyword index but never refreshed its stored embedding — a merged
    item's semantic representation stayed frozen at its pre-merge text
    indefinitely. Fixed to re-embed on merge, live and in replay, matching
    the pattern `consolidation.rs`'s summary promotion already used.

### Known gaps (documented, not silent)
- SC-005 (clear failure on a missing/corrupted embedding model) and
  `embedding_backfill`'s per-item error-counting path are now covered by
  dedicated automated tests added during convergence; both were previously
  verified only manually/by reasoning.

## [0.6.0] — 2026-11-26

Feature 006: memory pipeline quality improvements. Fixes five issues found
during real-world use: noisy prefetch queries, missing assistant-turn retention,
inaccessible review queue, absent outcome feedback loop, and unconfigurable
prefetch budget. Also patches two correctness bugs caught by the converge loop
(duplicate review_id on cluster operations, missing `cluster_id` in list output).

### Added
- **Prefetch stop-word gate** (`~/.hermes/plugins/pamet/__init__.py`): short or
  noise-only queries (< 3 signal tokens after stop-word removal) now skip the
  `pamet recall` subprocess call entirely, eliminating false recall noise on
  messages like "who am i?", "go", "ok".  Stop-word list is a frozen set of 20
  common English function words; configurable at the Python layer without a Rust
  rebuild.
- **Configurable prefetch budget**: `plugins.pamet.prefetch_budget` in Hermes
  `config.yaml` controls how many results the prefetch call requests (default 5).
  Set to `0` to fully disable prefetch (useful during low-context sessions).
- **Assistant-turn retention**: `sync_turn()` now also writes `assistant_content`
  (up to 2 000 chars) through the same `remember` write path, so agent replies
  containing durable facts are captured, not only user messages.  Low-value gate
  applies: assistant content with < 3 tokens is silently skipped (no subprocess
  round-trip).
- **Enriched review list** (`pamet review list --limit N`): output now includes
  `cluster_id=<val>` alongside reason, source count, and summary preview so a
  human can feed the ID directly into `approve-cluster` / `skip-cluster`.
- **Batch cluster operations**: `pamet review approve-cluster <cluster_id>` and
  `pamet review skip-cluster <cluster_id>` resolve all pending review items for a
  cluster in a single command.  Verified at 287 ms on an 18 000-member cluster
  (SC-004 ≤ 1 s SLA).
- **`cluster_members(summary_item_id)` index** (`src/storage/schema.rs`): speeds
  up the `GROUP BY` subquery in `list_enriched` on stores with 1 000+ cluster
  members.  EXPLAIN confirms COVERING INDEX use on both the aggregate subquery and
  the direct join.

### Fixed
- **Duplicate review_id on cluster operations** (`src/services/review.rs`):
  `resolve_cluster_items` used a plain JOIN that produced N rows per cluster (one
  per `cluster_members` row), causing `resolve()` to error with `NotPending` after
  the first call and abort the entire approve/skip for any cluster with > 1 member.
  Fixed with `SELECT DISTINCT`.
- **`is_low_value` threshold** (`src/services/write_policy.rs`): inputs of < 3
  tokens (single word, two words) were not caught by the previous filler-word
  list; now rejected unconditionally before the filler check.
- **Question-fragment storage** (`src/lib.rs`): `extract_candidate_texts` now
  drops `?`-terminated segments so bare questions are never written as facts.
  A `hit_delimiter` flag prevents the whole-text fallback from re-emitting
  question-only input.

### Removed
- **Postgres branches in `review.rs`**: the five `#[cfg(feature = "postgres-backend")]`
  / `Backend::Postgres` blocks in `src/services/review.rs` were dormant dead code
  — `review.rs` only ever ran on SQLite.  Removed for clarity; the rest of the
  codebase continues to support the `postgres-backend` feature flag.

## [0.5.0] — 2026-10-20 (first tagged release)

First tagged release, covering everything built to date (features 001-005). No prior
tags exist for this repo, so this release's notes cover the full history rather than
a diff against a previous tag.

### Added
- **Feature 001 — Memory Store MVP**: rule-based write policy (store/merge/supersede/
  skip/review, no learned component by design — Constitution Principle III), hybrid
  retrieval (vector + keyword, fused with RRF), full outcome logging, embedded SQLite
  storage, `pamet` CLI, event-sourced spine (Constitution Principle I).
- **Feature 002 — Consolidation & Eval Harness**: a "sleep" pass that clusters
  near-duplicate memories into reviewed summaries and flags contradictions, plus an eval
  harness scoring Pamet (and optionally Hindsight as a baseline) against a fixed probe set.
- **Feature 003 — Postgres Storage Backend**: optional Postgres+pgvector backend (`postgres-backend`
  Cargo feature) for genuine concurrent connections, selected purely by the `--db` connection
  string (no code change) alongside the unchanged SQLite fallback; `pamet migrate` to move an
  existing store onto it; fixed during convergence: an r2d2 connection-pool default of 30s meant
  `Store::open()` against an unreachable Postgres host didn't actually fail fast (FR-007) — now
  an explicit 5s timeout.
- **Feature 004 — Hindsight → Pamet Migration + Comparison** (`baseline-hindsight` Cargo feature):
  `pamet import-hindsight` migrates a live Hindsight bank through the real `remember()` write
  path (not a bulk insert) so write-policy decisions apply to migrated data exactly as they would
  to a live write, with a resumable side-SQLite ledger; `pamet compare-hindsight` runs a fixed
  query set against both systems and reports latency/success per query. Run against a real
  production Hindsight bank (~15,400+ memories) as part of this release; see Known Issues below
  for what that run found.
- **Feature 005 — Fix Pamet's Write-Policy Near-Dup Scan**: feature 004's real migration exposed
  genuine superlinear write cost (4.4s → 101.9s per 200-item batch, climbing) on
  topically-overlapping real conversational data — every write compared the candidate against
  every active item via exact cosine similarity. Fixed with a keyword-index pre-filter
  (`candidate_items()`, reusing the existing BM25-style retrieval index, capped at 200
  candidates, zero-overlap short-circuits to empty) ahead of the exact scan. Does **not** change
  any write-policy decision threshold — only narrows the candidate set (Constitution Principle
  III: rules untouched). Verified flat-cost on the real migrated corpus and on a dedicated
  scale/correctness regression test, on both the SQLite and Postgres backends, including a
  planted contradiction-band case (not just the merge band) and a direct small-store timing
  assertion.

### Fixed (operational, not a code change)
- Repaired 5 corrupted Postgres TOAST chunks (contiguous OIDs) in the user's live Hindsight
  instance's own `memory_units.embedding` column that were causing every `recall()` call to fail
  with `DataCorruptedError`. This is a fix to the operator's Hindsight deployment data, not to
  Pamet's code — called out here because it's what made feature 004's comparison harness produce
  a real two-sided result instead of Hindsight failing 0/18.

### Known findings from the real-data runs (not current defects)
- The original feature-004 migration run against live data was deliberately stopped partway
  (2,936/~15,400+ items) once the superlinear trend was clearly confirmed, rather than letting it
  run for hours — this is exactly what feature 005 fixes. A full re-run to completion with the
  fix applied is a natural follow-up, not yet done as part of this release.
- The real Pamet-vs-Hindsight comparison (after the TOAST repair) shows Pamet responding ~2.7x
  faster (≈920ms vs. ≈2,510ms avg per query at the then-current corpus size) but returning a
  fixed top-5 vs. Hindsight's LLM-extracted 30-54 results per query — a genuine quality/speed
  tradeoff, not a bug on either side.
