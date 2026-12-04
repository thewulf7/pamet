//! Consolidation job (research.md §1-4, FR-001..FR-004, FR-010). T014-T018.
//!
//! Rule-based — no learned component (Constitution Principle III). Runs as
//! its own entry point over a read of the event log; never invoked from
//! `remember()`/`recall()` (Principle IV, Two-Speed Memory Separation) —
//! callers (the CLI's `consolidate` subcommand) own the scheduling.

use crate::error::Result;
use crate::models::{Cluster, MemoryItem, ReviewReason};
use crate::services::{embedding, events, gram, write_policy};
use crate::storage::{Backend, Store};
use chrono::Utc;
use rusqlite::params;
use uuid::Uuid;

/// T044 (feature 009): deliberately **decoupled** from
/// `write_policy::LOW_CONFIDENCE_THRESHOLD` — they used to be the same
/// constant (both 0.5), which looked like reuse but was actually a
/// dangerous accidental coupling. Lowering `LOW_CONFIDENCE_THRESHOLD` to
/// 0.30 (T044's own real fix, for write-time near-duplicate detection) would
/// have *also* lowered this clustering bar, since `cluster_items()` used to
/// reference that same constant — making consolidation sweep genuine
/// contradictions into a cluster *before* `flag_contradictions()` ever sees
/// them (confirmed via a real regression:
/// `contradicting_facts_are_flagged_for_review_not_auto_resolved_t048`
/// started failing, because the fixture's sim≈0.449 crossed the lowered
/// 0.30 bar and got clustered instead of flagged). That would silently
/// resolve a contradiction FR-003/US1-AC2 explicitly requires to always go
/// to review, never auto-resolve — this constant exists specifically to
/// keep consolidation's clustering aggressiveness exactly where it was
/// before T044, independent of whatever write_policy's own threshold does.
pub const CLUSTER_SIMILARITY_THRESHOLD: f32 = 0.5;

#[derive(Debug, Clone, serde::Serialize)]
pub struct ConsolidationSummary {
    pub run_id: String,
    pub items_processed: i64,
    pub clusters_formed: i64,
    pub contradictions_flagged: i64,
    pub items_decayed: i64,
    /// Feature 008: clusters this run formed whose combined member text was
    /// too short to be a meaningful n-gram model (< `gram::GRAM_ORDER`
    /// tokens) — not an error, just skipped (FR-003/Edge Case).
    pub grams_skipped_too_small: i64,
}

/// Run one consolidation pass: cluster near-duplicates into summaries, flag
/// unresolved contradictions for review, record the run. Safe to call
/// repeatedly (FR-010) — already-consolidated items are excluded from future
/// clustering, so a re-run over an unchanged store forms zero new clusters.
pub fn run(store: &Store) -> Result<ConsolidationSummary> {
    interrupt_stale_runs(store)?;

    let run_id = Uuid::new_v4().to_string();
    let started_at = Utc::now().to_rfc3339();
    events::append_event(
        store,
        "consolidation_run_started",
        &serde_json::json!({"run_id": run_id, "started_at": started_at}),
    )?;
    match &store.backend {
        Backend::Sqlite(conn) => {
            conn.execute(
                "INSERT INTO consolidation_runs (id, started_at, status) VALUES (?1, ?2, 'running')",
                params![run_id, started_at],
            )?;
        }
        #[cfg(feature = "postgres-backend")]
        Backend::Postgres(pool) => {
            let mut conn = pool.get()?;
            conn.execute(
                "INSERT INTO consolidation_runs (id, started_at, status) VALUES ($1, $2, 'running')",
                &[&run_id, &started_at],
            )?;
        }
    }

    let items = active_unconsolidated_items(store)?;
    let items_processed = items.len() as i64;

    let clusters = cluster_items(&items);
    let mut grams_skipped_too_small = 0i64;
    for cluster in &clusters {
        let gram_built = form_summary(store, &run_id, cluster, &items)?;
        if !gram_built {
            grams_skipped_too_small += 1;
        }
    }
    let clusters_formed = clusters.len() as i64;

    let contradictions_flagged = flag_contradictions(store, &items, &clusters)?;
    let items_decayed = flag_decayed_items(store, &run_id)?;

    let finished_at = Utc::now().to_rfc3339();
    events::append_event(
        store,
        "consolidation_run_finished",
        &serde_json::json!({
            "run_id": run_id, "finished_at": finished_at, "items_processed": items_processed,
            "clusters_formed": clusters_formed, "contradictions_flagged": contradictions_flagged,
            "items_decayed": items_decayed, "status": "completed",
        }),
    )?;
    match &store.backend {
        Backend::Sqlite(conn) => {
            conn.execute(
                "UPDATE consolidation_runs SET finished_at = ?1, items_processed = ?2, clusters_formed = ?3, \
                    contradictions_flagged = ?4, status = 'completed' WHERE id = ?5",
                params![finished_at, items_processed, clusters_formed, contradictions_flagged, run_id],
            )?;
        }
        #[cfg(feature = "postgres-backend")]
        Backend::Postgres(pool) => {
            let mut conn = pool.get()?;
            conn.execute(
                "UPDATE consolidation_runs SET finished_at = $1, items_processed = $2, clusters_formed = $3, \
                    contradictions_flagged = $4, status = 'completed' WHERE id = $5",
                &[&finished_at, &(items_processed as i32), &(clusters_formed as i32), &(contradictions_flagged as i32), &run_id],
            )?;
        }
    }

    Ok(ConsolidationSummary {
        run_id,
        items_processed,
        clusters_formed,
        contradictions_flagged,
        items_decayed,
        grams_skipped_too_small,
    })
}

/// FR-002/SC-006 (T047): every decay adjustment currently in effect MUST be
/// traceable via `export-log`. Decay itself stays a pure read-time ranking
/// computation (no new per-item column, no per-recall-per-item event — that
/// would flood the log on every live `recall()` and violate Principle IV's
/// spirit of keeping the hot path unburdened). Instead, each consolidation
/// run — already a separate, schedulable, off-the-live-path pass — scans
/// every active item and emits one `item_decayed` observation event per
/// currently-decayed item, batched into this one run. Non-destructive and
/// re-runnable: an item already known-decayed simply gets re-observed on
/// the next run, same as `consolidation_run_finished` is emitted every run
/// regardless of whether anything changed.
fn flag_decayed_items(store: &Store, run_id: &str) -> Result<i64> {
    let now = Utc::now();
    let rows: Vec<(String, String, Option<String>, i64)> = match &store.backend {
        Backend::Sqlite(conn) => {
            let mut stmt = conn.prepare(
                "SELECT id, created_at, last_used_at, use_count FROM memory_items WHERE tombstoned_at IS NULL",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        }
        #[cfg(feature = "postgres-backend")]
        Backend::Postgres(pool) => {
            let mut conn = pool.get()?;
            conn.query(
                "SELECT id, created_at, last_used_at, use_count FROM memory_items WHERE tombstoned_at IS NULL",
                &[],
            )?
            .into_iter()
            .map(|r| (r.get(0), r.get(1), r.get(2), r.get::<_, i32>(3) as i64))
            .collect()
        }
    };

    let mut decayed = 0i64;
    for (item_id, created_at, last_used_at, use_count) in rows {
        let m = crate::models::decay::multiplier(
            &created_at,
            last_used_at.as_deref(),
            use_count,
            now,
            crate::models::decay::DECAY_AFTER_DAYS,
            crate::models::decay::DECAY_PENALTY,
        );
        if m < 1.0 {
            events::append_event(
                store,
                "item_decayed",
                &serde_json::json!({
                    "run_id": run_id, "item_id": item_id, "multiplier": m,
                    "observed_at": now.to_rfc3339(),
                }),
            )?;
            decayed += 1;
        }
    }
    Ok(decayed)
}

/// Any run left `running` by a killed/crashed previous process is marked
/// `interrupted` via its own event (FR-010; every state change stays
/// event-sourced, Principle I) before a new run starts.
fn interrupt_stale_runs(store: &Store) -> Result<()> {
    let stale: Vec<(String, i64, i64, i64)> = match &store.backend {
        Backend::Sqlite(conn) => {
            let mut stmt = conn.prepare(
                "SELECT id, items_processed, clusters_formed, contradictions_flagged \
                 FROM consolidation_runs WHERE status = 'running'",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        }
        #[cfg(feature = "postgres-backend")]
        Backend::Postgres(pool) => {
            let mut conn = pool.get()?;
            conn.query(
                "SELECT id, items_processed, clusters_formed, contradictions_flagged \
                 FROM consolidation_runs WHERE status = 'running'",
                &[],
            )?
            .into_iter()
            .map(|r| {
                (
                    r.get(0),
                    r.get::<_, i32>(1) as i64,
                    r.get::<_, i32>(2) as i64,
                    r.get::<_, i32>(3) as i64,
                )
            })
            .collect()
        }
    };
    for (run_id, items_processed, clusters_formed, contradictions_flagged) in stale {
        let finished_at = Utc::now().to_rfc3339();
        events::append_event(
            store,
            "consolidation_run_finished",
            &serde_json::json!({
                "run_id": run_id, "finished_at": finished_at, "items_processed": items_processed,
                "clusters_formed": clusters_formed, "contradictions_flagged": contradictions_flagged,
                "status": "interrupted",
            }),
        )?;
        match &store.backend {
            Backend::Sqlite(conn) => {
                conn.execute(
                    "UPDATE consolidation_runs SET finished_at = ?1, status = 'interrupted' WHERE id = ?2",
                    params![finished_at, run_id],
                )?;
            }
            #[cfg(feature = "postgres-backend")]
            Backend::Postgres(pool) => {
                let mut conn = pool.get()?;
                conn.execute(
                    "UPDATE consolidation_runs SET finished_at = $1, status = 'interrupted' WHERE id = $2",
                    &[&finished_at, &run_id],
                )?;
            }
        }
    }
    Ok(())
}

/// Active items not yet folded into any cluster (data-model.md: once an
/// item is a `cluster_members.source_item_id`, it's permanently excluded
/// from future clustering — this is what makes re-running `consolidate`
/// idempotent, FR-010).
fn active_unconsolidated_items(store: &Store) -> Result<Vec<MemoryItem>> {
    crate::services::memory_items::active_items_where(
        store,
        "NOT EXISTS (SELECT 1 FROM cluster_members cm WHERE cm.source_item_id = memory_items.id)",
    )
}

/// Threshold-graph clustering (research.md §1, corrected after testing):
/// connects any pair whose cosine similarity clears `LOW_CONFIDENCE_THRESHOLD`
/// (the floor of write-time policy's "maybe the same thing" ambiguous band).
/// NOT `MERGE_SIMILARITY_THRESHOLD` — anything that clears that threshold is
/// already merged into a single row at write time (`write_policy::evaluate`
/// always re-scans active items before storing), so two coexisting active
/// items can never be >= `MERGE_SIMILARITY_THRESHOLD` similar to each other.
/// The items consolidation needs to catch are the ones write-time policy
/// deliberately left as separate rows — explicit-remember writes landing in
/// the ambiguous band bypass the review gate and are stored verbatim
/// (write_policy.rs `evaluate`, `!candidate.explicit_remember` guard).
/// T044: uses `CLUSTER_SIMILARITY_THRESHOLD` (this module's own constant,
/// deliberately decoupled from `write_policy::LOW_CONFIDENCE_THRESHOLD` —
/// see that constant's doc comment for why).
fn cluster_items(items: &[MemoryItem]) -> Vec<Cluster> {
    let n = items.len();
    let mut parent: Vec<usize> = (0..n).collect();

    fn find(parent: &mut [usize], x: usize) -> usize {
        if parent[x] != x {
            parent[x] = find(parent, parent[x]);
        }
        parent[x]
    }
    fn union(parent: &mut [usize], a: usize, b: usize) {
        let ra = find(parent, a);
        let rb = find(parent, b);
        if ra != rb {
            parent[ra] = rb;
        }
    }

    for i in 0..n {
        for j in (i + 1)..n {
            let sim = embedding::cosine_similarity(&items[i].embedding, &items[j].embedding);
            if sim >= CLUSTER_SIMILARITY_THRESHOLD {
                union(&mut parent, i, j);
            }
        }
    }

    let mut groups: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
    for i in 0..n {
        let root = find(&mut parent, i);
        groups.entry(root).or_default().push(i);
    }

    groups
        .into_values()
        .filter(|g| g.len() >= 2)
        .map(|g| Cluster {
            cluster_id: Uuid::new_v4().to_string(),
            member_item_ids: g.iter().map(|&idx| items[idx].id.clone()).collect(),
        })
        .collect()
}

/// Summary generation (research.md §2): deterministic "longest content
/// wins", not an LLM summary — a rule-based predecessor for Principle III.
/// Returns `true` if a gram model (feature 008) was built and persisted for
/// this cluster, `false` if its combined member text was too small
/// (FR-003/Edge Case) — used by `run()` to report `grams_skipped_too_small`.
fn form_summary(
    store: &Store,
    run_id: &str,
    cluster: &Cluster,
    items: &[MemoryItem],
) -> Result<bool> {
    let members: Vec<&MemoryItem> = cluster
        .member_item_ids
        .iter()
        .filter_map(|id| items.iter().find(|i| &i.id == id))
        .collect();
    let chosen = members
        .iter()
        .max_by(|a, b| {
            a.content
                .len()
                .cmp(&b.content.len())
                .then_with(|| b.created_at.cmp(&a.created_at))
        })
        .expect("cluster must have at least 2 members");

    let summary_id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();

    events::append_event(
        store,
        "cluster_formed",
        &serde_json::json!({
            "run_id": run_id, "cluster_id": cluster.cluster_id, "member_item_ids": cluster.member_item_ids,
        }),
    )?;

    let summary_event_id = events::append_event(
        store,
        "summary_created",
        &serde_json::json!({
            "run_id": run_id, "cluster_id": cluster.cluster_id, "summary_item_id": summary_id,
            "summary_content": chosen.content, "member_item_ids": cluster.member_item_ids,
        }),
    )?;

    let embedding = embedding::embed(&chosen.content)?;
    match &store.backend {
        Backend::Sqlite(conn) => {
            embedding::ensure_embedding_model_row(conn)?;
            conn.execute(
                "INSERT INTO memory_items (id, item_type, content, embedding_json, \
                    embedding_model_id, entities_json, confidence, \
                    provenance_event_id, supersedes_id, created_at, use_count) \
                 VALUES (?1, 'summary', ?2, ?3, ?4, '[]', ?5, ?6, NULL, ?7, 0)",
                params![
                    summary_id,
                    chosen.content,
                    serde_json::to_string(&embedding)?,
                    embedding::MODEL_ID,
                    chosen.confidence as f64,
                    summary_event_id,
                    now
                ],
            )?;
            embedding::upsert_vector_row(conn, &summary_id, &embedding)?;
            conn.execute(
                "INSERT INTO memory_items_fts (id, content) VALUES (?1, ?2)",
                params![summary_id, chosen.content],
            )?;
            for member_id in &cluster.member_item_ids {
                conn.execute(
                    "INSERT INTO cluster_members (id, cluster_id, summary_item_id, source_item_id, consolidation_run_id, created_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![Uuid::new_v4().to_string(), cluster.cluster_id, summary_id, member_id, run_id, now],
                )?;
            }
        }
        #[cfg(feature = "postgres-backend")]
        Backend::Postgres(pool) => {
            let mut conn = pool.get()?;
            let vector = pgvector::Vector::from(embedding);
            conn.execute(
                "INSERT INTO memory_items (id, item_type, content, embedding, entities_json, confidence, \
                    provenance_event_id, supersedes_id, created_at, use_count) \
                 VALUES ($1, 'summary', $2, $3, '[]', $4, $5, NULL, $6, 0)",
                &[&summary_id, &chosen.content, &vector, &(chosen.confidence as f32), &summary_event_id, &now],
            )?;
            for member_id in &cluster.member_item_ids {
                conn.execute(
                    "INSERT INTO cluster_members (id, cluster_id, summary_item_id, source_item_id, consolidation_run_id, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6)",
                    &[&Uuid::new_v4().to_string(), &cluster.cluster_id, &summary_id, member_id, &run_id, &now],
                )?;
            }
        }
    }

    // Constitution II: "Low-confidence writes...MUST be flagged for human
    // review before being promoted into consolidated knowledge." Every
    // cluster consolidation forms is, by construction, in the ambiguous
    // 0.5-0.85 band (anything >= 0.85 already merged at write time — see
    // `cluster_items()` docs) — so the new summary is itself a low-
    // confidence promotion. It's created now (satisfying the spec's
    // Acceptance Scenario 1: "clustered into one consolidated item...
    // recoverable via the event log") but reuses the EXISTING
    // `pending_review_candidate_ids` filter in `lib.rs::recall()` to stay
    // invisible to retrieval until a human resolves this review entry —
    // the same "write_decision + review_queue, excluded from recall while
    // pending" mechanism Phase 1 already uses for ambiguous writes, so
    // nothing new is invented. Resolve via `pamet review resolve <id>
    // --decision store` (accept) or `--decision skip` (reject).
    write_review_gate(store, &summary_id, &chosen.content, summary_event_id, &now)?;

    // Feature 008 (US1): derive and persist a frozen trigram model from this
    // cluster's member texts. `cluster.cluster_id` is minted fresh exactly
    // once per cluster (see `cluster_items()`) and its membership never
    // changes afterward, so there is no "stale model" case to detect here —
    // `gram::persist()`'s `ON CONFLICT DO NOTHING` is purely defensive.
    let member_texts: Vec<String> = members.iter().map(|m| m.content.clone()).collect();
    match gram::build_for_cluster(&cluster.cluster_id, run_id, &member_texts) {
        Some(model) => {
            gram::persist(store, &model)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Source items whose cluster's summary has been confirmed (non-pending,
/// non-rejected review) — T042/SC-005, see `lib.rs::recall()`.
pub fn confirmed_cluster_source_ids(store: &Store) -> Result<std::collections::HashSet<String>> {
    let sql = "SELECT cm.source_item_id FROM cluster_members cm \
         JOIN write_decisions wd ON wd.resulting_item_id = cm.summary_item_id \
         JOIN review_queue rq ON rq.write_decision_id = wd.id \
         WHERE rq.status NOT IN ('pending', 'resolved_skip')";
    let mut out = std::collections::HashSet::new();
    match &store.backend {
        crate::storage::Backend::Sqlite(conn) => {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for r in rows {
                out.insert(r?);
            }
        }
        #[cfg(feature = "postgres-backend")]
        crate::storage::Backend::Postgres(pool) => {
            let mut conn = pool.get()?;
            for row in conn.query(sql, &[])? {
                out.insert(row.get::<_, String>(0));
            }
        }
    }
    Ok(out)
}

fn write_review_gate(
    store: &Store,
    summary_id: &str,
    summary_content: &str,
    summary_event_id: i64,
    now: &str,
) -> Result<()> {
    let write_decision_id = match &store.backend {
        Backend::Sqlite(conn) => {
            conn.execute(
                "INSERT INTO write_decisions (event_id, candidate_content, decision, rule_name, \
                    rule_inputs_json, resulting_item_id, created_at) VALUES (?1, ?2, 'review', \
                    'consolidation_cluster_review', '{}', ?3, ?4)",
                params![summary_event_id, summary_content, summary_id, now],
            )?;
            conn.last_insert_rowid()
        }
        #[cfg(feature = "postgres-backend")]
        Backend::Postgres(pool) => {
            let mut conn = pool.get()?;
            let row = conn.query_one(
                "INSERT INTO write_decisions (event_id, candidate_content, decision, rule_name, \
                    rule_inputs_json, resulting_item_id, created_at) VALUES ($1, $2, 'review', \
                    'consolidation_cluster_review', '{}', $3, $4) RETURNING id",
                &[&summary_event_id, &summary_content, &summary_id, &now],
            )?;
            row.get::<_, i64>(0)
        }
    };
    match &store.backend {
        Backend::Sqlite(conn) => {
            conn.execute(
                "INSERT INTO review_queue (write_decision_id, reason, status, created_at) VALUES (?1, ?2, 'pending', ?3)",
                params![write_decision_id, ReviewReason::ConsolidationClusterPromotion.as_str(), now],
            )?;
        }
        #[cfg(feature = "postgres-backend")]
        Backend::Postgres(pool) => {
            let mut conn = pool.get()?;
            conn.execute(
                "INSERT INTO review_queue (write_decision_id, reason, status, created_at) VALUES ($1, $2, 'pending', $3)",
                &[&write_decision_id, &ReviewReason::ConsolidationClusterPromotion.as_str(), &now],
            )?;
        }
    }
    Ok(())
}

/// Contradiction flagging during consolidation (research.md §4): reuses the
/// exact write-time heuristic, applied pairwise among items that did NOT
/// cluster together, within the existing "maybe the same thing" similarity
/// band. Writes to the existing review queue — never auto-resolved.
fn flag_contradictions(store: &Store, items: &[MemoryItem], clusters: &[Cluster]) -> Result<i64> {
    let clustered: std::collections::HashSet<&str> = clusters
        .iter()
        .flat_map(|c| c.member_item_ids.iter().map(|s| s.as_str()))
        .collect();

    let mut flagged = 0i64;
    let mut seen_pairs: std::collections::HashSet<(String, String)> = Default::default();

    for i in 0..items.len() {
        if clustered.contains(items[i].id.as_str()) {
            continue;
        }
        for j in (i + 1)..items.len() {
            if clustered.contains(items[j].id.as_str()) {
                continue;
            }
            let sim = embedding::cosine_similarity(&items[i].embedding, &items[j].embedding);
            if !(write_policy::CONTRADICTION_SIMILARITY_FLOOR
                ..write_policy::MERGE_SIMILARITY_THRESHOLD)
                .contains(&sim)
            {
                continue;
            }
            let candidate = write_policy::Candidate {
                content: items[j].content.clone(),
                item_type: items[j].item_type.clone(),
                explicit_remember: false,
            };
            if write_policy::detect_contradiction(&candidate, Some(&items[i])) {
                let mut pair = [items[i].id.clone(), items[j].id.clone()];
                pair.sort();
                let pair_key = (pair[0].clone(), pair[1].clone());
                if seen_pairs.insert(pair_key)
                    && flag_one_contradiction(store, &items[i], &items[j])?
                {
                    flagged += 1;
                }
            }
        }
    }
    Ok(flagged)
}

/// Anchor the review entry on whichever of the two conflicting items has a
/// discoverable originating `write_decisions` row (every real item has one;
/// this is defensive for edge cases like replayed/synthetic data).
fn flag_one_contradiction(store: &Store, a: &MemoryItem, b: &MemoryItem) -> Result<bool> {
    let (newer, older) = if a.created_at >= b.created_at {
        (a, b)
    } else {
        (b, a)
    };
    let find_decision_for = |id: &str| -> Option<i64> {
        match &store.backend {
            Backend::Sqlite(conn) => conn
                .query_row(
                    "SELECT id FROM write_decisions WHERE resulting_item_id = ?1 ORDER BY id DESC LIMIT 1",
                    params![id],
                    |r| r.get(0),
                )
                .ok(),
            #[cfg(feature = "postgres-backend")]
            Backend::Postgres(pool) => {
                let mut conn = pool.get().ok()?;
                conn.query_one(
                    "SELECT id FROM write_decisions WHERE resulting_item_id = $1 ORDER BY id DESC LIMIT 1",
                    &[&id],
                )
                .ok()
                .map(|r| r.get(0))
            }
        }
    };
    let write_decision_id = find_decision_for(&newer.id).or_else(|| find_decision_for(&older.id));
    let Some(write_decision_id) = write_decision_id else {
        return Ok(false);
    };
    let now = Utc::now().to_rfc3339();
    match &store.backend {
        Backend::Sqlite(conn) => {
            conn.execute(
                "INSERT INTO review_queue (write_decision_id, reason, status, created_at) VALUES (?1, ?2, 'pending', ?3)",
                params![write_decision_id, ReviewReason::ConsolidationContradiction.as_str(), now],
            )?;
        }
        #[cfg(feature = "postgres-backend")]
        Backend::Postgres(pool) => {
            let mut conn = pool.get()?;
            conn.execute(
                "INSERT INTO review_queue (write_decision_id, reason, status, created_at) VALUES ($1, $2, 'pending', $3)",
                &[&write_decision_id, &ReviewReason::ConsolidationContradiction.as_str(), &now],
            )?;
        }
    }
    Ok(true)
}
