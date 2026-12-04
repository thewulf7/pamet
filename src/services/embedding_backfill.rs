//! Batched, idempotent backfill of real embeddings for pre-existing
//! `memory_items` rows (US3/T019, feature 009). SQLite-only — per
//! spec.md's own Assumptions, this feature does not need to account for
//! any other storage backend (the project's storage is SQLite-only going
//! forward, a separate, already-decided change).
//!
//! Finds every row with `embedding_model_id IS NULL` or not matching the
//! currently configured model, generates its real embedding via the same
//! `embedding::embed()` the live write path uses, writes the
//! `memory_items_vec` row + `embedding_model_id` update, and emits one
//! `embedding_backfilled` event per item (data-model.md) so the whole
//! operation is replayable from the event log alone (Constitution
//! Principle I) without ever re-running the ONNX model during replay —
//! the event payload carries the real embedding vector itself, not just
//! an item id, exactly like `cluster_gram_model_built`'s payload carries
//! the full gram table (feature 008's precedent).

use crate::error::Result;
use crate::services::{embedding, events};
use crate::storage::{Backend, Store};
use rusqlite::params;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, serde::Serialize)]
pub struct BackfillSummary {
    pub backfilled: usize,
    pub already_current: usize,
    pub errors: usize,
    pub elapsed: Duration,
}

/// Runs the backfill in batches of `batch_size` rows at a time (contracts/
/// cli-contract.md's `--batch-size` flag) — a single big `SELECT *` would
/// hold every stale row's content in memory at once against a store the
/// size of the project's own real ~25,000-item one; batching keeps memory
/// bounded and makes an interrupted run's partial progress still safely
/// resumable (idempotent re-run per contracts/cli-contract.md).
pub fn backfill(store: &Store, batch_size: usize) -> Result<BackfillSummary> {
    let start = Instant::now();
    let mut summary = BackfillSummary {
        backfilled: 0,
        already_current: 0,
        errors: 0,
        elapsed: Duration::default(),
    };

    let Backend::Sqlite(conn) = &store.backend else {
        #[cfg(feature = "postgres-backend")]
        return Err(crate::error::Error::Validation(
            "embedding backfill requires the sqlite backend (postgres-backend not yet \
             supported here — spec.md's own Assumptions scope this feature to sqlite-only)"
                .into(),
        ));
        #[cfg(not(feature = "postgres-backend"))]
        unreachable!("Backend has only one variant when postgres-backend is disabled")
    };
    embedding::ensure_embedding_model_row(conn)?;

    // Count rows already correctly tagged *before* this run touches
    // anything — the main loop's own WHERE clause excludes these by
    // design (it only ever selects stale rows), so without this separate
    // count `already_current` would always report 0 regardless of real
    // store state, which isn't the informative number
    // contracts/cli-contract.md's summary line promises.
    summary.already_current = conn.query_row(
        "SELECT COUNT(*) FROM memory_items WHERE tombstoned_at IS NULL AND embedding_model_id = ?1",
        params![embedding::MODEL_ID],
        |row| row.get::<_, i64>(0),
    )? as usize;

    // Ids that failed to embed this run — excluded from subsequent batch
    // queries so one bad row (e.g. content the tokenizer can't handle)
    // can never cause the outer loop to re-select it forever. Bounded by
    // the real error count, never unbounded growth in normal operation.
    let mut failed_ids: Vec<String> = Vec::new();

    loop {
        // Re-query each iteration (not an OFFSET-paginated scan): every
        // successfully backfilled row stops matching this WHERE clause, so
        // the next batch naturally picks up where the last one left off —
        // safe even if the process is killed mid-run and restarted later.
        let exclude = if failed_ids.is_empty() {
            String::new()
        } else {
            let quoted = failed_ids
                .iter()
                .map(|id| format!("'{}'", id.replace('\'', "''")))
                .collect::<Vec<_>>()
                .join(",");
            format!(" AND id NOT IN ({quoted})")
        };
        let sql = format!(
            "SELECT id, content FROM memory_items \
             WHERE tombstoned_at IS NULL \
               AND (embedding_model_id IS NULL OR embedding_model_id != ?1){exclude} \
             LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows: Vec<(String, String)> = stmt
            .query_map(params![embedding::MODEL_ID, batch_size as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;

        if rows.is_empty() {
            break;
        }

        for (item_id, content) in rows {
            match embedding::embed(&content) {
                Ok(vector) => {
                    conn.execute(
                        "UPDATE memory_items SET embedding_model_id = ?1 WHERE id = ?2",
                        params![embedding::MODEL_ID, item_id],
                    )?;
                    embedding::upsert_vector_row(conn, &item_id, &vector)?;
                    events::append_event(
                        store,
                        "embedding_backfilled",
                        &serde_json::json!({
                            "item_id": item_id,
                            "embedding_model_id": embedding::MODEL_ID,
                            "embedding": vector,
                        }),
                    )?;
                    summary.backfilled += 1;
                }
                Err(e) => {
                    // One bad item must not abort the whole batched run
                    // (contracts/cli-contract.md: safe to re-run, already-
                    // backfilled items skipped) — count it, exclude it from
                    // future queries this run (see `failed_ids` above), and
                    // move on to the rest of the batch.
                    eprintln!("embedding backfill: item {item_id} failed: {e}");
                    summary.errors += 1;
                    failed_ids.push(item_id);
                }
            }
        }
    }

    summary.elapsed = start.elapsed();
    Ok(summary)
}
