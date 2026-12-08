# Benchmarks & Comparison

> **All Pamet numbers below are directly measured** against this project's own live memory store (~27,000 real conversational memories) and checked-in regression benchmarks. Nothing is extrapolated unless explicitly labeled.

<div align="center">

| **54.4 ms** | **~46x faster** | **0.81x** | **9m 12s** | **0** |
| :---: | :---: | :---: | :---: | :---: |
| Recall p50 at **26,826** real items | vs. Hindsight's measured 2,510 ms avg | Write batch ratio across 3k overlapping items | Live backfill of 26,142 items (`~21 ms/item`) | Items lost on live migration (SQL-verified) |

</div>

---

## 1. Recall Latency & Scaling

Measured with `all-MiniLM-L6-v2` (ONNX FP32, 384-dim) and `sqlite-vec` (`vec0` KNN) + SQLite FTS5 (BM25) fused via Reciprocal Rank Fusion (RRF), 30 samples after warmup (`specs/009-local-embedding-search/spec.md`, T014).

```mermaid
xychart-beta
    title "Recall Latency Comparison (ms, lower is better)"
    x-axis ["Pamet v0.7 (300)", "Pamet v0.7 (26.8k)", "Pre-v0.7 (10k)", "Pre-v0.7 (15k)", "Hindsight (15k)"]
    y-axis "Latency (ms)" 0 --> 2600
    bar [17.4, 54.4, 500, 920, 2510]
```

| Configuration | Corpus Size | Latency | Retrieval Overhead (above `embed()`) | Relative Speed |
|---|---:|---:|---:|---|
| `embed()` alone (query encoding) | N/A | **17.9 ms** p50 | 0 ms | Constant baseline |
| **Pamet v0.7.0** (`vec0` + FTS5 + RRF) | 300 items | **17.4 ms** p50 | ~0 ms | `▏` Within noise of `embed()` |
| **Pamet v0.7.0** (`vec0` + FTS5 + RRF) | 26,826 items | **54.4 ms** p50 | ~36.5 ms | `▍` **~9x-17x faster** than pre-v0.7 |
| Pre-v0.7.0 (brute-force JSON scan) | 10,000 items | 500+ ms | 500+ ms | `████` Missed 100 ms target by ~5x |
| Pre-v0.7.0 (brute-force JSON scan) | ~15,000 items | ~920 ms avg | ~920 ms | `███████` Measured in Feature 004 |
| Hindsight (`vectorize-io`, live bank) | ~15,446 items | ~2,510 ms avg | N/A (server + LLM) | `████████████████████` 18 real queries |

> [!NOTE]
> **Honest scaling read:** Recall latency is **sub-linear**, not flat O(1). Growing the store ~89x (300 to 26,826 items) grew total recall p50 by ~3x (17.4 ms to 54.4 ms). That stays well inside interactive agent budgets while handling 2.7x more data at a fraction of the old brute-force cost.

---

## 2. Write, Consolidation & Backfill Throughput

| Workload | Measured Result | Engineering Detail |
|---|---|---|
| **Pre-005 bulk migration** *(before fix)* | `4.4 s` -> `101.9 s` / 200 items (~23x slowdown by item 2,800) | O(n^2) full-table cosine scan on topically overlapping real data (projected 4+ hrs for 15.4k items) |
| **Post-005 bulk migration** *(keyword pre-filter)* | **15,453 items in 12.8 min** (flat `5-13 s` / 200 items, 0 errors) | Real Hindsight bank migrated through live `remember()` write policy |
| **v0.7.0 overlapping writes** *(FTS5 + `vec0` union)* | **0.81x** first-to-last batch ratio (`17.9 s` -> `14.5 s` across 3,000 items) | `vec0` KNN (`~0.11-0.18 ms`) + FTS5 (`~0.13-0.38 ms`) catches zero-keyword-overlap near-dups without quadratic blowup |
| **One-time ONNX backfill** *(pre-rollout copy)* | **11m 55s** (`715.1 s`, `~27.4 ms/item`, 0 errors) | 26,142 items, 500/batch, idempotent, resumable, event-sourced |
| **One-time ONNX backfill** *(live store)* | **9m 12s** (`551.9 s`, `~21.1 ms/item`, 0 errors) | 27,245 total = 26,826 active + 419 tombstoned, zero lost (SQL-verified) |
| **Batch review queue** (`approve-cluster` / `skip-cluster`) | **287 ms** on an 18,000-member cluster | Covering index on `cluster_members(summary_item_id)` |

---

## 3. Retrieval & Write-Policy Accuracy

| Check | Result | What It Proves |
|---|---|---|
| **Eval harness** (`eval_probes_v1.json`) | **11 / 12** (`new_fact_recall` 3/3, `update_supersession` 3/3, `general_precision` 3/3, `forgetting_abstention` 2/3) | Zero regression after swapping in real ONNX embeddings, recalibrating thresholds, and fixing merge refresh |
| **Zero-shared-word recall** (`test_vector_search.rs`) | **Ranked #1** | `"our coffee maker is broken"` retrieves `"The espresso machine ... stopped working"` above unrelated facts (impossible under hashed BoW) |
| **Zero-shared-word write dedup** (`test_write_policy_semantic_dedup.rs`) | **Routed to `Review`** (`0.588` cosine) | Paraphrase with zero shared tokens is caught at write time instead of silently creating a duplicate |
| **Post-merge embedding refresh** (`test_merge_embedding_refresh.rs`) | **Live + Replay identical** | Merging a near-duplicate refreshes both `embedding_json` and `memory_items_vec` immediately and on event-log replay |

---

## 4. Head-to-Head: Pamet vs. Hindsight

Measured directly against the same operator's live Hindsight (`vectorize-io`) bank (~15,446 memories migrated into Pamet, 18 real conversational queries in `specs/004-hindsight-pamet-memory-migration/`).

| Dimension | Pamet (v0.7.0) | Hindsight (`vectorize-io`) |
|---|---|---|
| **Recall latency** | **54.4 ms** p50 (26,826 items, local `vec0`) | ~2,510 ms avg (18 real queries after TOAST repair) |
| **Write path** | Deterministic rules + local ONNX (0 LLM calls) | LLM extraction + classification pipeline |
| **Output shape** | Fixed top-k budget (default 5) of stored items | 30-54 LLM-extracted/synthesized facts per query |
| **Runtime footprint** | Single Rust binary + SQLite file + 90 MB ONNX model | Python API server + embedded Postgres (`pg0`) + LLM API |
| **Offline / sovereign** | **100% local & offline** after one-time `fetch-model` | Requires external LLM API calls |
| **Auditability & recovery** | Append-only event log; full DB + vectors rebuildable from events | Mutable Postgres state (suffered live `pg_toast` corruption during testing, requiring manual chunk repair) |

> [!TIP]
> **The real tradeoff:** Pamet is ~46x faster on recall with zero server overhead and zero per-write LLM spend. Hindsight spends LLM tokens at write and read time to return broader synthesized context (30-54 facts per query). Pamet keeps the hot path fast and deterministic, deferring synthesis to offline consolidation ("sleep").

---

## 5. Architectural Landscape

Qualitative comparison against other agent memory layers *(only Pamet and Hindsight were directly benchmarked in this repository)*:

| System | Runtime Footprint | Write Policy | Offline / Local-First | Event-Sourced Replay |
|---|---|---|---|---|
| **Pamet** | Single Rust binary + SQLite + local ONNX (90 MB) | Explicit deterministic rules (logged for future learning) | ✅ Yes (zero network after model fetch) | ✅ Yes (full state & vectors rebuildable from log) |
| **Hindsight** | Python server + embedded Postgres (`pg0`) + LLM API | LLM extraction | ❌ No (LLM API) | ❌ No |
| **Mem0** | Python/hosted service + vector DB + optional graph DB | LLM extraction & dedup | ⚠️ Partial (self-hosted possible, LLM-driven) | ❌ No |
| **Zep / Graphiti** | Server + Neo4j / FalkorDB + LLM API | LLM temporal knowledge graph | ⚠️ Partial (self-hosted graph + LLM) | ❌ No (temporal edges, not derived-view replay) |
| **Letta (MemGPT)** | Python server + DB + LLM tool-calling loop | Agent self-edits memory blocks via LLM | ⚠️ Partial (depends on LLM backend) | ❌ No (message history, not derived-view replay) |
