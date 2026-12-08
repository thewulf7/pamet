<div align="center">

# Pamet

**A fast, local-first, event-sourced memory layer for AI agents, written in Rust.**

[![Release](https://img.shields.io/badge/release-v0.7.0-blue.svg)](https://github.com/thewulf7/pamet/releases/tag/v0.7.0)
[![Rust](https://img.shields.io/badge/rust-2021-orange.svg)](https://www.rust-lang.org/)
[![Storage](https://img.shields.io/badge/storage-SQLite%20%2B%20sqlite--vec-003B57.svg)](https://github.com/asg017/sqlite-vec)
[![Embeddings](https://img.shields.io/badge/embeddings-all--MiniLM--L6--v2%20ONNX-2ea44f.svg)](docs/BENCHMARKS.md)
[![Offline](https://img.shields.io/badge/network-100%25%20offline%20runtime-success.svg)](#quickstart)

[Quickstart](#quickstart) · [Benchmarks & Comparison](docs/BENCHMARKS.md) · [Launch & MCP Guide](docs/GUIDE.md) · [Changelog](CHANGELOG.md)

</div>

---

Pamet gives AI agents durable cross-session memory without running a database server, burning LLM tokens on every write, or locking state inside an opaque mutable store. Every write decision, retrieval, consolidation pass, and outcome is recorded in an **append-only event log**, and the live store (SQLite + `sqlite-vec` KNN + FTS5) is a pure, rebuildable materialized view.

- **Local & offline by default:** single native Rust binary, single SQLite file, frozen local ONNX embedder (`all-MiniLM-L6-v2`, 384-dim, 90 MB). Zero network calls at runtime.
- **Explicit rules before learning:** deterministic write policy (`store` / `merge` / `supersede` / `skip` / `review`) with full outcome logging so future learned models train on real usage data, never guesswork.
- **Fast hybrid retrieval:** `sqlite-vec` (`vec0`) semantic search + SQLite FTS5 (BM25) fused via Reciprocal Rank Fusion (RRF), answering in **54.4 ms p50** at 26,826 real memories.
- **Event-sourced spine:** every memory, vector, tombstone, and consolidation summary can be reconstructed byte-for-byte from the event log.

---

## Architecture

```mermaid
flowchart LR
    Agent["AI Agent (CLI / MCP / Plugin)"] --> Remember["remember()"]
    Agent --> Recall["recall()"]
    Agent --> Outcome["outcome()"]

    Remember --> Embed["Local ONNX Embedder<br/>all-MiniLM-L6-v2 (384d)"]
    Embed --> Policy["Rule-Based Write Policy<br/>FTS5 + vec0 candidate union"]
    Policy --> Log[("Append-Only Event Log")]

    Log --> View[("SQLite Materialized View<br/>memory_items · FTS5 · vec0")]
    Recall --> EmbedQ["Local ONNX Embedder"] --> View
    View --> RRF["Hybrid RRF Fusion"] --> Agent
    Outcome --> Log
    View -. "offline sleep pass" .-> Consolidate["Consolidation +<br/>Deterministic N-Gram Summaries"] --> Log
```

---

## Performance & Comparison

Measured directly against this project's own live memory store (~27,000 real memories) and a live Hindsight (`vectorize-io`) bank on the same corpus. Full scaling curves, accuracy checks, and architecture tables live in **[`docs/BENCHMARKS.md`](docs/BENCHMARKS.md)**.

| Metric | Pamet v0.7.0 (`vec0` + ONNX) | Pre-v0.7.0 (brute-force JSON) | Hindsight (live bank) |
|---|---|---|---|
| **Recall latency** | **54.4 ms** p50 (26,826 items) | ~920 ms avg (~15k) / 500+ ms (10k) | ~2,510 ms avg (18 real queries) |
| **Query embedding** | **17.9 ms** p50 (local ONNX) | <1 ms (hashed BoW, no semantics) | External API / server |
| **Write scaling (3k overlapping)** | **Flat** (`0.81x` batch ratio) | Quadratic pre-005 (4.4 s -> 101.9 s) | LLM extraction per write |
| **Live backfill (26,142 items)** | **9m 12s** (~21 ms/item, 0 lost) | N/A | N/A |
| **Eval probes (`eval_probes_v1`)** | **11 / 12** + zero-shared-word recall | 11 / 12 (word-match only) | 30-54 LLM-extracted facts/query |
| **Runtime footprint** | Single Rust binary + SQLite + 90 MB ONNX | Single Rust binary + SQLite | Python server + `pg0` + LLM API |

---

## Quickstart

```sh
# 1. Build (CLI only, or add --features mcp for the pamet-mcp stdio server)
cargo build --release
cargo test

# 2. One-time model setup (the ONLY command that touches the network; idempotent)
./target/release/pamet --db ./pamet.db embedding fetch-model

# 3. Store, retrieve, and close the outcome loop
./target/release/pamet --db ./pamet.db remember --text "Deploy window is Tuesdays 2-4pm UTC." --explicit-remember
./target/release/pamet --db ./pamet.db recall --query "when can we ship to production"
```

Upgrading an existing store from before v0.7.0? Run a one-time backfill to re-embed pre-existing rows (batched, resumable, event-sourced):

```sh
./target/release/pamet --db ./pamet.db embedding backfill
```

### Optional Build Features

```sh
cargo build --release --features mcp                 # Adds pamet-mcp stdio MCP server
cargo build --release --features baseline-hindsight  # Adds Hindsight migration & comparison CLI
cargo build --release --features postgres-backend    # Optional Postgres+pgvector backend (legacy)
```

### Docker

```sh
docker build -t pamet .
docker volume create pamet-data

docker run --rm -v pamet-data:/data pamet --db /data/pamet.db embedding fetch-model
docker run --rm -v pamet-data:/data pamet --db /data/pamet.db remember --text "a fact" --explicit-remember
docker run --rm -v pamet-data:/data pamet --db /data/pamet.db recall --query "a fact"
```

`pamet` is a CLI, not a daemon. Each `docker run` executes one command against the mounted volume. Pass `--build-arg FEATURES=mcp,baseline-hindsight` to enable optional Cargo features. `docker-compose.yml` wraps the same image.

---

## Documentation & Connecting an Agent

- **[`docs/GUIDE.md`](docs/GUIDE.md):** Full CLI reference, wiring `pamet-mcp` into Claude Code, and reproducible end-to-end cross-session memory verification (including real gotchas).
- **[`docs/BENCHMARKS.md`](docs/BENCHMARKS.md):** Full latency scaling, write throughput, backfill numbers, eval accuracy, and Pamet vs. Hindsight / Mem0 / Zep / Letta comparisons.
- **[`CHANGELOG.md`](CHANGELOG.md):** Release history from v0.5.0 through v0.7.0.
- **[`what-we-could-build-overview.md`](what-we-could-build-overview.md):** Long-term vision and design notes.

---

## What's Shipped (Features 001-009)

<details>
<summary><strong>Click to expand the full feature-by-feature breakdown & spec-kit artifacts</strong></summary>

- **Feature 001: Memory Store MVP** (`specs/001-memory-store-mvp/`): Rule-based write policy (`store`/`merge`/`supersede`/`skip`/`review`), hybrid retrieval (vector + keyword, RRF), outcome logging, embedded SQLite, append-only event log.
- **Feature 002: Consolidation & Eval Harness** (`specs/002-consolidation-eval-harness/`): Offline "sleep" pass clustering near-duplicates into reviewed summaries and flagging contradictions, plus a deterministic eval harness (`pamet eval`).
- **Feature 003: Storage Backend & Migration** (`specs/003-postgres-storage-backend/`): Optional `postgres-backend` Cargo feature and `pamet migrate` subcommand; SQLite remains the permanent default.
- **Feature 004: Hindsight Migration & Comparison** (`specs/004-hindsight-pamet-memory-migration/`): Resumable `pamet import-hindsight` through the live `remember()` path and side-by-side `pamet compare-hindsight` harness (`--features baseline-hindsight`).
- **Feature 005: Write-Policy Pre-Filter** (`specs/005-fix-pamet-write/`): Fixed O(n^2) write-time near-dup scan on real overlapping data using a bounded BM25 pre-filter, cutting a 4+ hour migration to 12.8 minutes without changing any policy rules.
- **Feature 006: Memory Pipeline Quality** (`specs/006-memory-pipeline-quality/`): Stop-word prefetch gate, assistant-turn retention, enriched review queue with batch `approve-cluster`/`skip-cluster` (287 ms on 18k members), configurable `prefetch_budget`, and covering index on `cluster_members`.
- **Feature 008: Deterministic Per-Cluster N-Gram Model** (`specs/008-deterministic-gram-model/`): Seeded, event-sourced n-gram summary generation (`pamet gram generate` / `show`) with zero out-of-vocabulary fabrication and byte-for-byte replay parity.
- **Feature 009: Real Local Semantic Search** (`specs/009-local-embedding-search/`): Frozen local ONNX embedder (`all-MiniLM-L6-v2`, 384-dim) + `sqlite-vec` `vec0` KNN index, `embedding fetch-model`/`backfill`, semantic write-time dedup union, and post-merge embedding refresh (live + replay).
- **Governance:** `.specify/memory/constitution.md` (project principles and non-negotiable constraints).

</details>

### Test Suite Layout (`tests/`)

| Directory | Scope |
|---|---|
| `tests/unit/` | Pure logic: write-policy rules, RRF fusion, n-gram model, ONNX embedder & missing-model failure path |
| `tests/contract/` | Library API contracts (`remember`, `recall`, `report_outcome`, `export_log`) |
| `tests/integration/` | Multi-step flows: write policy, semantic dedup, `vec0` search, backfill & error path, merge refresh, consolidation, replay/rebuild |
| `tests/smoke/` | Fast compiled-binary sanity check (`cargo test --test smoke`) |
| `tests/e2e/` | Process-level CLI scenarios, consolidation, and migration |
