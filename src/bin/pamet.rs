//! `pamet` CLI (contracts/cli-contract.md). T009, T016, T017, T027, T034.

use clap::{Parser, Subcommand};
use pamet::{Decision, Interaction, Store};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "pamet")]
struct Cli {
    #[arg(long, default_value = "./pamet.db")]
    db: String,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Remember {
        #[arg(long)]
        text: String,
        #[arg(long, default_value = "cli")]
        source_id: String,
        #[arg(long)]
        explicit_remember: bool,
    },
    Recall {
        #[arg(long)]
        query: String,
        #[arg(long, default_value_t = 5)]
        budget: usize,
    },
    Outcome {
        #[arg(long)]
        event_id: i64,
        #[arg(long)]
        item_id: String,
        #[arg(long, action = clap::ArgAction::Set, value_parser = clap::value_parser!(bool))]
        used: bool,
    },
    Review {
        #[command(subcommand)]
        action: ReviewAction,
    },
    Forget {
        #[arg(long)]
        item_id: String,
    },
    ExportLog {
        #[arg(long)]
        since: Option<String>,
    },
    Consolidate {},
    Eval {
        #[arg(long, default_value = "tests/fixtures/eval_probes_v1.json")]
        fixtures: String,
        #[arg(long)]
        with_hindsight: bool,
        #[arg(long)]
        report_out: Option<String>,
    },
    /// Migrate every event from `--from` into `--to`, replaying through the
    /// exact same event-sourced rebuild machinery `pamet` uses to verify a
    /// store against its own log (Constitution Principle I) — not a bespoke
    /// copy tool. `--to` may be a fresh or existing store of either backend.
    Migrate {
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
    },
    /// Feature 004 US1/US2: import every memory from a live Hindsight bank
    /// into this store via the real `remember()` write path (not a bulk
    /// insert — see spec.md FR-002). Requires `--features baseline-hindsight`.
    ImportHindsight {
        #[arg(long, default_value = "hermes")]
        bank: String,
        #[arg(long, default_value = "./hindsight_migration_ledger.db")]
        ledger: String,
        #[arg(long)]
        base_url: Option<String>,
    },
    /// Feature 004 US3: run a fixed query set against both this Pamet
    /// store and the live Hindsight bank, writing a side-by-side latency +
    /// results report. Requires `--features baseline-hindsight`.
    CompareHindsight {
        #[arg(long)]
        queries: String,
        #[arg(long, default_value = "hermes")]
        bank: String,
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        report_out: Option<String>,
    },
    /// Feature 008: deterministic per-cluster n-gram model — generate or
    /// inspect (contracts/cli-contract.md).
    Gram {
        #[command(subcommand)]
        action: GramAction,
    },
    /// Feature 009: real local embedding model setup (contracts/cli-contract.md).
    Embedding {
        #[command(subcommand)]
        action: EmbeddingAction,
    },
}

#[derive(Subcommand)]
enum EmbeddingAction {
    /// One-time setup: download + checksum-verify the frozen ONNX embedding
    /// model into the local cache directory. Idempotent — safe to re-run.
    /// The only command in this CLI that touches the network.
    FetchModel {},
    /// US3/T020: re-derive real embeddings for every pre-existing
    /// `memory_items` row that doesn't yet carry the current model's id
    /// (contracts/cli-contract.md). Idempotent — already-backfilled items
    /// are skipped on re-run.
    Backfill {
        #[arg(long, default_value = "500")]
        batch_size: usize,
    },
}

#[derive(Subcommand)]
enum GramAction {
    /// Sample a persisted cluster's model (US2). `--rng-seed` omitted ⇒
    /// output is valid but not reproducible run-to-run.
    Generate {
        #[arg(long)]
        cluster_id: String,
        #[arg(long)]
        rng_seed: Option<u64>,
        #[arg(long)]
        max_tokens: Option<usize>,
    },
    /// Report a persisted cluster's model stats without generating (US3).
    Show {
        #[arg(long)]
        cluster_id: String,
    },
}

#[derive(Subcommand)]
enum ReviewAction {
    /// List pending review items. With --enriched (default): shows summary text and source count.
    List {
        #[arg(long)]
        status: Option<String>,
        /// Max items to return (default 20).
        #[arg(long, default_value = "20")]
        limit: usize,
    },
    Resolve {
        #[arg(long)]
        review_id: i64,
        #[arg(long)]
        decision: String,
    },
    /// T013 [US3]: Approve all pending review items for a cluster.
    ApproveCluster {
        /// Cluster ID (from `review list` output).
        cluster_id: String,
    },
    /// T013 [US3]: Skip all pending review items for a cluster.
    SkipCluster {
        /// Cluster ID (from `review list` output).
        cluster_id: String,
    },
}

fn parse_decision(s: &str) -> Option<Decision> {
    match s {
        "store" => Some(Decision::Store),
        "merge" => Some(Decision::Merge),
        "supersede" => Some(Decision::Supersede),
        "skip" => Some(Decision::Skip),
        _ => None,
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    // `migrate` opens its own two stores (--from/--to) instead of the
    // default `--db` store, and must not fail just because `--db`'s file
    // doesn't exist.
    if let Command::Migrate { from, to } = &cli.command {
        return match run_migrate(from, to) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::from(1)
            }
        };
    }

    // `embedding fetch-model` needs no `--db` store at all — it only
    // touches the local model cache directory.
    if let Command::Embedding {
        action: EmbeddingAction::FetchModel {},
    } = &cli.command
    {
        return match pamet::services::embedding::fetch_model() {
            Ok(outcomes) => {
                for o in &outcomes {
                    let status = if o.already_current {
                        "already current"
                    } else {
                        "fetched"
                    };
                    println!("{} ({status})", o.dest.display());
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::from(1)
            }
        };
    }

    let store = match Store::open(&cli.db) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("storage error: {e}");
            return ExitCode::from(1);
        }
    };

    let result = run(&store, cli.command);
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}

fn run_migrate(from: &str, to: &str) -> Result<ExitCode, pamet::Error> {
    let source = Store::open(from)?;
    let target = Store::open(to)?;
    let summary = pamet::services::rebuild::rebuild_into(&source, &target)?;
    println!(
        "migration_complete items={} events={} reviews_pending={} reviews_resolved={}",
        summary.items, summary.events, summary.reviews_pending, summary.reviews_resolved
    );
    Ok(ExitCode::SUCCESS)
}

fn run(store: &Store, command: Command) -> Result<ExitCode, pamet::Error> {
    match command {
        Command::Remember {
            text,
            source_id,
            explicit_remember,
        } => {
            let interaction = Interaction {
                source_id,
                text,
                explicit_remember,
            };
            let decisions = pamet::remember(store, &interaction)?;
            for d in decisions {
                println!(
                    "{} rule={} item={}",
                    d.decision.as_str(),
                    d.rule_name,
                    d.resulting_item_id.unwrap_or_else(|| "-".to_string())
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Recall { query, budget } => {
            let result = pamet::recall(store, &query, Some(budget))?;
            if result.items.is_empty() {
                println!("no relevant memory found");
            } else {
                for item in &result.items {
                    println!("{} [{}] {}", item.id, item.item_type.as_str(), item.content);
                }
            }
            eprintln!("event_id={}", result.event_id);
            Ok(ExitCode::SUCCESS)
        }
        Command::Outcome {
            event_id,
            item_id,
            used,
        } => {
            pamet::report_outcome(store, event_id, &item_id, used)?;
            println!("ok");
            Ok(ExitCode::SUCCESS)
        }
        Command::Review { action } => match action {
            ReviewAction::List { status, limit } => {
                let rows = pamet::list_enriched_review(
                    store,
                    status.as_deref().or(Some("pending")),
                    limit,
                )?;
                for r in rows {
                    let summary = r
                        .summary_text
                        .map(|t| {
                            let truncated = t.chars().take(80).collect::<String>();
                            if t.len() > 80 {
                                format!("{}…", truncated)
                            } else {
                                truncated
                            }
                        })
                        .unwrap_or_else(|| "(no summary)".to_string());
                    let cluster = r
                        .cluster_id
                        .map(|c| format!(" cluster_id={c}"))
                        .unwrap_or_default();
                    println!(
                        "{} reason={} sources={}{} \"{}\"",
                        r.id, r.reason, r.source_count, cluster, summary
                    );
                }
                Ok(ExitCode::SUCCESS)
            }
            ReviewAction::Resolve {
                review_id,
                decision,
            } => {
                let decision = parse_decision(&decision).ok_or_else(|| {
                    pamet::Error::Validation(format!("invalid decision '{decision}'"))
                })?;
                pamet::resolve_review(store, review_id, decision)?;
                println!("ok");
                Ok(ExitCode::SUCCESS)
            }
            ReviewAction::ApproveCluster { cluster_id } => {
                let n = pamet::approve_cluster(store, &cluster_id)?;
                println!("ok clusters_approved={n}");
                Ok(ExitCode::SUCCESS)
            }
            ReviewAction::SkipCluster { cluster_id } => {
                let n = pamet::skip_cluster(store, &cluster_id)?;
                println!("ok clusters_skipped={n}");
                Ok(ExitCode::SUCCESS)
            }
        },
        Command::Forget { item_id } => {
            pamet::tombstone(store, &item_id)?;
            println!("ok");
            Ok(ExitCode::SUCCESS)
        }
        Command::ExportLog { since } => {
            let events = pamet::export_log(store, since.as_deref())?;
            for e in events {
                println!("{}", serde_json::to_string(&e).unwrap_or_default());
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Consolidate {} => {
            let summary = pamet::consolidate(store)?;
            println!(
                "consolidation_run={} items={} clusters={} contradictions={} decayed={} grams_skipped_too_small={}",
                summary.run_id,
                summary.items_processed,
                summary.clusters_formed,
                summary.contradictions_flagged,
                summary.items_decayed,
                summary.grams_skipped_too_small
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Gram { action } => match action {
            GramAction::Generate {
                cluster_id,
                rng_seed,
                max_tokens,
            } => {
                let model = pamet::services::gram::load(store, &cluster_id)?
                    .ok_or_else(|| pamet::services::gram::no_model_error(&cluster_id))?;
                println!(
                    "{}",
                    pamet::services::gram::generate(&model, rng_seed, max_tokens)
                );
                Ok(ExitCode::SUCCESS)
            }
            GramAction::Show { cluster_id } => {
                let model = pamet::services::gram::load(store, &cluster_id)?
                    .ok_or_else(|| pamet::services::gram::no_model_error(&cluster_id))?;
                println!("{}", pamet::services::gram::describe(&model));
                Ok(ExitCode::SUCCESS)
            }
        },
        Command::Eval {
            fixtures,
            with_hindsight,
            report_out,
        } => {
            let report = pamet::services::eval_harness::run_and_report(
                store,
                std::path::Path::new(&fixtures),
                with_hindsight,
            )?;
            let out_path = report_out.unwrap_or_else(|| {
                format!(
                    "./pamet-eval-report-{}.json",
                    chrono::Utc::now().format("%Y%m%d%H%M%S")
                )
            });
            pamet::services::eval_harness::write_report_file(
                &report,
                std::path::Path::new(&out_path),
            )?;
            println!("report written to {out_path}");
            if pamet::services::eval_harness::pamet_report_all_passed(&report) {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::from(1))
            }
        }
        Command::Migrate { .. } => {
            unreachable!("migrate is handled directly in main() before run()")
        }
        Command::Embedding {
            action: EmbeddingAction::FetchModel {},
        } => {
            unreachable!("embedding fetch-model is handled directly in main() before run()")
        }
        Command::Embedding {
            action: EmbeddingAction::Backfill { batch_size },
        } => {
            let summary = pamet::services::embedding_backfill::backfill(store, batch_size)?;
            println!(
                "backfilled={} already_current={} errors={} elapsed={:?}",
                summary.backfilled, summary.already_current, summary.errors, summary.elapsed
            );
            if summary.errors > 0 {
                Ok(ExitCode::from(1))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
        #[cfg(feature = "baseline-hindsight")]
        Command::ImportHindsight {
            bank,
            ledger,
            base_url,
        } => {
            let client =
                pamet::services::baseline_hindsight::HindsightClient::new(base_url.as_deref());
            if !client.is_reachable() {
                return Err(pamet::Error::Validation(
                    "hindsight unreachable (checked /health)".into(),
                ));
            }
            let summary = pamet::services::hindsight_migration::migrate_bank(
                &client,
                &bank,
                store,
                std::path::Path::new(&ledger),
            )?;
            println!(
                "hindsight_import_complete total_in_bank={} already_migrated={} migrated_valid={} migrated_tombstoned={} skipped_empty={} errors={}",
                summary.total_in_bank, summary.already_migrated, summary.migrated_valid,
                summary.migrated_tombstoned, summary.skipped_empty, summary.errors
            );
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(not(feature = "baseline-hindsight"))]
        Command::ImportHindsight { .. } => Err(pamet::Error::Validation(
            "import-hindsight requires building with --features baseline-hindsight".into(),
        )),
        #[cfg(feature = "baseline-hindsight")]
        Command::CompareHindsight {
            queries,
            bank,
            base_url,
            report_out,
        } => {
            let client =
                pamet::services::baseline_hindsight::HindsightClient::new(base_url.as_deref());
            let query_list = pamet::services::hindsight_comparison::load_queries(
                std::path::Path::new(&queries),
            )?;
            let report = pamet::services::hindsight_comparison::run_comparison(
                store,
                &client,
                &bank,
                &query_list,
            );
            let out_path = report_out.unwrap_or_else(|| {
                format!(
                    "./pamet-hindsight-comparison-{}.json",
                    chrono::Utc::now().format("%Y%m%d%H%M%S")
                )
            });
            pamet::services::hindsight_comparison::write_report_file(
                &report,
                std::path::Path::new(&out_path),
            )?;
            println!("report written to {out_path}");
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(not(feature = "baseline-hindsight"))]
        Command::CompareHindsight { .. } => Err(pamet::Error::Validation(
            "compare-hindsight requires building with --features baseline-hindsight".into(),
        )),
    }
}
