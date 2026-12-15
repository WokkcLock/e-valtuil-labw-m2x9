mod align;
mod case;
mod config;
mod judge;
mod metrics;
mod report;

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use common::config::LlmConfig;
use common::constants::{chapter_kind, chapter_section_status, chapter_status};
use common::db;
use common::doc_ir::{ChapterDocument, ChapterKind, strip_micro_markup};
use common::entities::{chapter_sections, chapter_translations, chapters, novels, pipeline_states};
use common::parser;
use common::splitter::slice_by_scalar_range;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QueryOrder,
};
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;
use translate::contract::{self, ChapterTranslationOutput};
use translate::llm_client::LlmClient;
use translate::pipeline::{
    PipelineRunContext, PipelineRunOptions, build_pipeline, default_registry,
};
use uuid::Uuid;

use align::{AlignedUnit, RawSectionSlice, align_chapter};
use case::{BenchCase, GoldenTerm, bench_root, load_all_cases, load_case};
use config::{
    BenchMode, JudgeConfig, MasterConfig, ProfileConfig, resolve_llm_config_path, resolve_path,
};
use judge::{JudgeCache, JudgeEngine, JudgeSummary, UnitJudgeResult, compute_unit_cache_key};
use metrics::{GlossaryPair, RunMetrics, analyze_section};
use report::{
    AlignedUnitReport, BenchRunReport, ChapterReport, LeaderboardRow, SectionReport,
    write_leaderboard_artifacts, write_run_artifacts,
};

struct ProfileSummary {
    profile_path: String,
    row: Option<LeaderboardRow>,
    report_abs_path: Option<PathBuf>,
    error: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let root = bench_root();
    let (master, master_path) = MasterConfig::load(&root)?;

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new(&master.log_level)),
        )
        .init();

    let registered: Vec<&str> = default_registry()
        .list()
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    println!("Master config        : {}", master_path.display());
    println!("Registered pipelines : {:?}", registered);
    println!(
        "Judge enabled        : {} (version={}, max_units={}, concurrency={}, cache={}, pairwise={}, vs_ref={})",
        master.judge.enabled,
        master.judge.judge_version,
        master.judge.max_units,
        master.judge.concurrency.max(1),
        master.judge.cache_enabled,
        master.judge.pairwise_enabled,
        master.judge.pairwise_vs_reference,
    );
    if master.profiles.is_empty() {
        println!("No profiles enabled in bench.toml (`profiles = []`). Nothing to run.");
        return Ok(());
    }
    println!(
        "Queued profiles ({})  : {:?}\n",
        master.profiles.len(),
        master.profiles
    );

    let runs_dir = root.join("runs");
    let judge_engine = build_judge_engine(&root, &master)?;
    let judge_cache: Option<Arc<Mutex<JudgeCache>>> =
        if master.judge.enabled && master.judge.cache_enabled {
            let cache_path = runs_dir.join(".judge_cache.json");
            Some(Arc::new(Mutex::new(JudgeCache::load(cache_path))))
        } else {
            None
        };
    let batch_ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();

    let mut results = Vec::with_capacity(master.profiles.len());
    for (idx, profile_ref) in master.profiles.iter().enumerate() {
        println!(
            "────────────────────────────────────────────────────────────\n[{}/{}] Running profile: {}",
            idx + 1,
            master.profiles.len(),
            profile_ref
        );
        match run_profile(
            &root,
            &master,
            judge_engine.clone(),
            judge_cache.clone(),
            profile_ref,
        )
        .await
        {
            Ok((row, report_abs_path)) => {
                results.push(ProfileSummary {
                    profile_path: profile_ref.clone(),
                    row: Some(row),
                    report_abs_path: Some(report_abs_path),
                    error: None,
                });
            }
            Err(e) => {
                eprintln!("Profile `{}` failed: {:#}", profile_ref, e);
                results.push(ProfileSummary {
                    profile_path: profile_ref.clone(),
                    row: None,
                    report_abs_path: None,
                    error: Some(format!("{e:#}")),
                });
            }
        }
    }

    let ok_rows: Vec<LeaderboardRow> = results.iter().filter_map(|r| r.row.clone()).collect();
    let lb_path = if !ok_rows.is_empty() {
        Some(write_leaderboard_artifacts(&runs_dir, &batch_ts, &ok_rows)?)
    } else {
        None
    };

    println!("\n════════════════════════════════════════════════════════════");
    println!("Bench Batch Summary ({} profiles):", results.len());
    let mut failed = 0usize;
    for r in &results {
        if let Some(err) = &r.error {
            failed += 1;
            println!("  [FAIL] {} -> {}", r.profile_path, err);
        } else if let (Some(row), Some(rp)) = (&r.row, &r.report_abs_path) {
            println!("{}", format_batch_summary_row(&r.profile_path, row, rp));
        }
    }
    if let Some(lb) = lb_path {
        println!("  Leaderboard : {}", lb.display());
        println!(
            "  Latest      : {}",
            runs_dir.join("latest-leaderboard.html").display()
        );
    }
    println!("════════════════════════════════════════════════════════════");

    if failed > 0 {
        bail!("{failed} profile(s) failed");
    }
    Ok(())
}

fn format_batch_summary_row(profile_path: &str, row: &LeaderboardRow, rp: &Path) -> String {
    let mqm_str = row
        .judge
        .as_ref()
        .map(|j| {
            format!(
                "MQM={:.1} (Pen/1k={:.1} C/M/m={}/{}/{} A:{:.0}/V:{:.0}/S:{:.0}/T:{:.0}/F:{:.0})",
                j.mqm_total,
                j.penalty_per_1k,
                j.critical_count,
                j.major_count,
                j.minor_count,
                j.by_dimension.accuracy,
                j.by_dimension.voice,
                j.by_dimension.style,
                j.by_dimension.terminology,
                j.by_dimension.format
            )
        })
        .unwrap_or_else(|| "MQM=off".to_string());

    let mut pairwise_extra = String::new();
    if let Some(pw) = row.judge.as_ref().and_then(|j| j.pairwise.as_ref()) {
        pairwise_extra.push_str(&format!(" | vsBase={:.0}%", pw.effective_win_rate));
    }
    if let Some(pw_ref) = row.judge.as_ref().and_then(|j| j.pairwise_vs_ref.as_ref()) {
        pairwise_extra.push_str(&format!(" | vsRef={:.0}%", pw_ref.effective_win_rate));
    }

    format!(
        "  [OK]   {} ({} | {} [{}]) | {} | Hard={:.1}{} | sec={}/{} fail={}\n         Report: {}",
        profile_path,
        row.case_name,
        row.pipeline,
        row.tag,
        mqm_str,
        row.hard_score,
        pairwise_extra,
        row.metrics.translated_sections,
        row.metrics.total_sections,
        row.metrics.failed_sections,
        rp.display()
    )
}

fn build_judge_engine(root: &Path, master: &MasterConfig) -> Result<Option<Arc<JudgeEngine>>> {
    if !master.judge.enabled {
        return Ok(None);
    }
    let llm_path = resolve_llm_config_path(root, master.llm_config.as_deref())?;
    let llm_cfg = LlmConfig::from_path(&llm_path)?;
    let (pname, pcfg, model_id) = llm_cfg.resolve_provider_and_model(
        master.judge.provider.as_deref(),
        master.judge.model.as_deref(),
    )?;
    let client = Arc::new(LlmClient::with_provider(pcfg, &model_id));
    println!(
        "Judge client ready   : provider={} model={} (from {})",
        pname,
        model_id,
        llm_path.display()
    );
    Ok(Some(Arc::new(JudgeEngine::new(
        client,
        pname,
        model_id,
        master.judge.judge_version.clone(),
        master.judge.temperature,
    ))))
}

async fn run_profile(
    root: &Path,
    master: &MasterConfig,
    judge_engine: Option<Arc<JudgeEngine>>,
    judge_cache: Option<Arc<Mutex<JudgeCache>>>,
    profile_ref: &str,
) -> Result<(LeaderboardRow, PathBuf)> {
    let (profile, profile_path) = ProfileConfig::load(root, profile_ref)?;
    let all_cases = load_all_cases(root)?;
    let case = load_case(root, &profile.case).with_context(|| {
        let names: Vec<&str> = all_cases.iter().map(|c| c.name.as_str()).collect();
        format!("available cases: {:?}", names)
    })?;

    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let default_tag = profile_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&case.name)
        .to_string();
    let tag = profile
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or(default_tag);

    let pipeline_name = profile.pipeline.clone();
    println!("  Case     : {} ({})", case.name, case.title);
    println!(
        "  Pipeline : {} | Mode: {:?} | Tag: {}",
        pipeline_name, profile.mode, tag
    );

    let run_folder_name = format!("{}-{}-{}", case.name, sanitize_tag(&tag), ts);
    let out_dir = root.join("runs").join(&run_folder_name);
    std::fs::create_dir_all(&out_dir)?;

    let compare_path = profile.compare.as_deref().map(|p| resolve_path(root, p));
    let baseline_map = load_baseline_map(compare_path.as_deref())?;
    let compare_tag = baseline_map.as_ref().map(|(t, _)| t.clone());
    let ref_chapters = load_reference_chapters(&case, root).await?;

    let started = Instant::now();
    let (db_conn, novel_id, mode_label, model_name, chapter_filter) = match profile.mode {
        BenchMode::FromDb => {
            let raw_db = profile
                .from_db
                .as_deref()
                .context("mode = \"from_db\" requires `from_db` in profile config")?;
            let resolved = resolve_path(root, raw_db);
            let abs = std::fs::canonicalize(&resolved)
                .with_context(|| format!("from_db not found: {}", resolved.display()))?;
            let conn = open_from_db_snapshot(&abs, &out_dir).await?;
            let novel = novels::Entity::find()
                .order_by_desc(novels::Column::CreatedAt)
                .one(&conn)
                .await?
                .context("no novels found in from_db")?;
            let filter = if profile.chapters.is_empty() {
                None
            } else {
                Some(profile.chapters.clone())
            };
            (
                conn,
                novel.id,
                "from_db".to_string(),
                "existing-db".to_string(),
                filter,
            )
        }
        BenchMode::Live | BenchMode::BootstrapOnly => {
            let pipeline = build_pipeline(&pipeline_name)?;
            let llm_path = resolve_llm_config_path(
                root,
                profile
                    .llm_config
                    .as_deref()
                    .or(master.llm_config.as_deref()),
            )?;
            let llm_cfg = LlmConfig::from_path(&llm_path)?;
            let (pname, pcfg, model_id) = llm_cfg.resolve_provider_and_model(
                profile.provider.as_deref(),
                profile.model.as_deref(),
            )?;
            let cfg = Arc::new(llm_cfg.to_translation_config(&pname)?);
            let llm = Arc::new(LlmClient::with_provider(pcfg, &model_id));
            let model_label = format!("{pname}/{model_id}");
            println!("  Model    : {} (from {})", model_label, llm_path.display());

            let (conn, novel_id) = if let Some(ref reuse_raw) = profile.reuse_db {
                let reuse_src = resolve_path(root, reuse_raw);
                let target_db = out_dir.join("bench.db");
                copy_sqlite_snapshot(&reuse_src, &target_db)?;
                let conn = db::init_db(&format!("sqlite:{}?mode=rwc", target_db.display())).await?;
                let novel = novels::Entity::find()
                    .order_by_desc(novels::Column::CreatedAt)
                    .one(&conn)
                    .await?
                    .context("no novel found in reuse_db")?;
                (conn, novel.id)
            } else {
                let target_db = out_dir.join("bench.db");
                let conn = db::init_db(&format!("sqlite:{}?mode=rwc", target_db.display())).await?;
                let src_path = case.resolve_source(root);
                if !src_path.exists() {
                    bail!("source EPUB missing: {}", src_path.display());
                }
                let novel_id = import_epub(&conn, &src_path).await?;
                (conn, novel_id)
            };

            let selected = if profile.chapters.is_empty() {
                case.default_chapters.clone()
            } else {
                profile.chapters.clone()
            };

            if profile.reset_target_chapters && profile.mode == BenchMode::Live {
                reset_selected_story_chapters(&conn, &novel_id, &pipeline_name, &selected).await?;
            }

            let target_chapters = if selected.is_empty() {
                None
            } else {
                Some(selected.clone())
            };

            let ctx = PipelineRunContext {
                db: conn.clone(),
                config: Arc::clone(&cfg),
                llm: translate::pipeline::LlmSlots::uniform(Arc::clone(&llm)),
                novel_id: novel_id.clone(),
                job_id: format!("bench_{}_{}", pipeline.name(), ts),
                options: PipelineRunOptions {
                    retry_failed: true,
                    target_chapters: target_chapters.clone(),
                    params: profile.pipeline_params_json(),
                },
                cancel: CancellationToken::new(),
            };

            if profile.mode == BenchMode::BootstrapOnly {
                pipeline.run_action(&ctx, "bootstrap").await?;
            } else {
                pipeline.run(&ctx).await?;
            }

            if profile.mode == BenchMode::BootstrapOnly {
                (
                    conn,
                    novel_id,
                    "bootstrap_only".to_string(),
                    model_label,
                    Some(vec![]),
                )
            } else {
                (
                    conn,
                    novel_id,
                    format!("live(chapters={selected:?})"),
                    model_label,
                    target_chapters,
                )
            }
        }
    };

    let elapsed_secs = started.elapsed().as_secs_f64();
    let report = build_report(
        &db_conn,
        &novel_id,
        &case,
        &tag,
        &pipeline_name,
        &mode_label,
        &model_name,
        elapsed_secs,
        chapter_filter.as_deref(),
        &ref_chapters,
        baseline_map.as_ref().map(|(_, m)| m),
        compare_tag,
        judge_engine,
        judge_cache,
        &master.judge,
    )
    .await?;

    write_run_artifacts(&out_dir, &report)?;

    let report_abs = out_dir.join("report.html");
    let row = LeaderboardRow {
        profile: profile_ref.to_string(),
        case_name: case.name,
        pipeline: pipeline_name,
        tag,
        model: model_name,
        elapsed_secs,
        hard_score: report.metrics.hard_score,
        metrics: report.metrics,
        judge: report.judge,
        report_rel_path: format!("{run_folder_name}/report.html"),
    };
    Ok((row, report_abs))
}

async fn reset_selected_story_chapters(
    db: &DatabaseConnection,
    novel_id: &str,
    pipeline_name: &str,
    selected: &[usize],
) -> Result<()> {
    let all_ch = chapters::Entity::find()
        .filter(chapters::Column::NovelId.eq(novel_id))
        .order_by_asc(chapters::Column::ChapterIdx)
        .all(db)
        .await?;
    for ch in all_ch {
        if ch.chapter_kind != chapter_kind::STORY {
            continue;
        }
        let idx = ch.chapter_idx as usize;
        if selected.is_empty() || selected.contains(&idx) {
            reset_chapter_translations(db, &ch.id, pipeline_name).await?;
        }
    }
    Ok(())
}

async fn reset_chapter_translations(
    db: &DatabaseConnection,
    chapter_id: &str,
    pipeline_name: &str,
) -> Result<()> {
    chapter_sections::Entity::update_many()
        .col_expr(
            chapter_sections::Column::TranslationStatus,
            Expr::value(chapter_section_status::NO_TRANSLATE),
        )
        .col_expr(
            chapter_sections::Column::TranslationText,
            Expr::value(String::new()),
        )
        .filter(chapter_sections::Column::ChapterId.eq(chapter_id))
        .exec(db)
        .await?;

    chapter_translations::Entity::delete_many()
        .filter(chapter_translations::Column::ChapterId.eq(chapter_id))
        .filter(chapter_translations::Column::PipelineName.eq(pipeline_name))
        .exec(db)
        .await?;

    pipeline_states::Entity::delete_many()
        .filter(pipeline_states::Column::ScopeType.eq("chapter"))
        .filter(pipeline_states::Column::ScopeId.eq(chapter_id))
        .exec(db)
        .await?;
    Ok(())
}

fn append_os_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn copy_sqlite_snapshot(src: &Path, dst: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm"] {
        let stale = append_os_suffix(dst, suffix);
        if stale.exists() {
            std::fs::remove_file(&stale).with_context(|| {
                format!("failed to remove stale sqlite sidecar: {}", stale.display())
            })?;
        }
    }
    std::fs::copy(src, dst)
        .with_context(|| format!("failed to copy sqlite snapshot: {}", src.display()))?;
    // Copy only `-wal` if present; never copy `-shm` (SQLite replays `-wal` and rebuilds `-shm`).
    let wal_src = append_os_suffix(src, "-wal");
    if wal_src.is_file() {
        let wal_dst = append_os_suffix(dst, "-wal");
        std::fs::copy(&wal_src, &wal_dst).with_context(|| {
            format!(
                "failed to copy sqlite -wal sidecar: {}",
                wal_src.display()
            )
        })?;
    }
    Ok(())
}

async fn open_from_db_snapshot(src_db: &Path, out_dir: &Path) -> Result<DatabaseConnection> {
    let snapshot_copy = out_dir.join("from_db_snapshot.db");
    copy_sqlite_snapshot(src_db, &snapshot_copy)?;
    let conn = db::init_db(&format!("sqlite:{}?mode=rwc", snapshot_copy.display())).await?;
    Ok(conn)
}

fn sanitize_tag(tag: &str) -> String {
    tag.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

async fn load_reference_chapters(
    case: &BenchCase,
    root: &Path,
) -> Result<Vec<(Option<String>, String)>> {
    let Some(ref_path) = case.resolve_reference(root) else {
        return Ok(vec![]);
    };
    if !ref_path.exists() {
        tracing::warn!(path = %ref_path.display(), "reference EPUB configured but file missing");
        return Ok(vec![]);
    }
    let parsed = parser::parse_novel(&ref_path, "epub").await?;
    Ok(parsed
        .chapters
        .into_iter()
        .filter(|c| c.doc.kind == ChapterKind::Story)
        .skip(case.reference_chapter_offset)
        .map(|c| (c.title, c.source_text))
        .collect())
}

type BaselineMap = HashMap<(i64, i64), String>;

fn load_baseline_map(compare_dir: Option<&Path>) -> Result<Option<(String, BaselineMap)>> {
    let Some(dir) = compare_dir else {
        return Ok(None);
    };
    let summary_path = if dir.is_file() {
        dir.to_path_buf()
    } else {
        dir.join("summary.json")
    };
    let raw = std::fs::read_to_string(&summary_path)
        .with_context(|| format!("failed to read compare summary: {}", summary_path.display()))?;
    let prev: BenchRunReport = serde_json::from_str(&raw)?;
    let mut map = HashMap::new();
    for ch in prev.chapters {
        for sec in ch.sections {
            map.insert((ch.chapter_idx, sec.section_idx), sec.translation_text);
        }
    }
    Ok(Some((prev.tag, map)))
}

async fn import_epub(db: &DatabaseConnection, epub_path: &Path) -> Result<String> {
    let parsed = parser::parse_novel(epub_path, "epub").await?;
    let novel_id = format!("n_bench_{}", Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();

    novels::ActiveModel {
        id: Set(novel_id.clone()),
        user_id: Set("u_bench".into()),
        folder_id: Set(None),
        title: Set(parsed.title),
        author: Set(parsed.author),
        format: Set("epub".into()),
        source_filename: Set(epub_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("book.epub")
            .to_string()),
        storage_path: Set(epub_path.to_string_lossy().to_string()),
        cover_path: Set(None),
        filesize_bytes: Set(std::fs::metadata(epub_path)?.len() as i64),
        source_language: Set(parsed.detected_language),
        created_at: Set(now),
        updated_at: Set(now),
        series_id: Set(None),
    }
    .insert(db)
    .await?;

    let story_chapters = parsed
        .chapters
        .into_iter()
        .filter(|c| c.doc.kind == ChapterKind::Story);

    for (idx, ch) in story_chapters.enumerate() {
        let ch_id = format!("ch_bench_{}", Uuid::now_v7());
        let scalar_count = ch.source_text.chars().count() as i64;
        let source_doc_json = serde_json::to_string(&ch.doc)?;
        chapters::ActiveModel {
            id: Set(ch_id),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(idx as i64),
            title: Set(ch.title),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(ch.source_text),
            normalized_text: Set(ch.normalized_text),
            source_doc_json: Set(source_doc_json),
            source_text_scalar_count: Set(scalar_count),
            summary: Set(None),
        }
        .insert(db)
        .await?;
    }

    Ok(novel_id)
}

struct DocIrSlicesAnalysis {
    slices: Vec<RawSectionSlice>,
    missing_translatable_blocks: usize,
    missing_source_chars: usize,
}

fn analyze_doc_ir_slices_with_doc(
    translation: &chapter_translations::Model,
    chapter_idx: i64,
    source_doc: &ChapterDocument,
    baseline_map: Option<&HashMap<(i64, i64), String>>,
) -> Option<DocIrSlicesAnalysis> {
    if translation.translation_doc_json.trim().is_empty() {
        return None;
    }
    let output = match serde_json::from_str::<ChapterTranslationOutput>(&translation.translation_doc_json) {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!(
                chapter_id = %translation.chapter_id,
                error = %e,
                "failed to deserialize translation_doc_json in bench"
            );
            return None;
        }
    };

    let offsets = source_doc.block_plain_offsets();
    let mut covered_blocks: BTreeSet<u32> = BTreeSet::new();

    struct ValidSpan<'a> {
        start_block: u32,
        end_block: u32,
        scalar_start: usize,
        scalar_end: usize,
        source_text: String,
        outputs: &'a [String],
    }

    let mut valid_spans: Vec<ValidSpan<'_>> = Vec::with_capacity(output.spans.len());
    for span in &output.spans {
        if span.start_block > span.end_block {
            tracing::warn!(
                chapter_id = %translation.chapter_id,
                start_block = span.start_block,
                end_block = span.end_block,
                "skipping inverted translation span in bench"
            );
            continue;
        }
        let (Some(&(scalar_start, _, _)), Some(&(_, scalar_end, _))) = (
            offsets.get(&span.start_block),
            offsets.get(&span.end_block),
        ) else {
            tracing::warn!(
                chapter_id = %translation.chapter_id,
                start_block = span.start_block,
                end_block = span.end_block,
                "skipping translation span referencing out-of-range or non-translatable block in bench"
            );
            continue;
        };
        if scalar_end < scalar_start {
            tracing::warn!(
                chapter_id = %translation.chapter_id,
                start_block = span.start_block,
                end_block = span.end_block,
                "skipping translation span with invalid scalar range in bench"
            );
            continue;
        }

        let mut source_pieces: Vec<&str> = Vec::new();
        for (&block_idx, (_, _, piece)) in offsets.range(span.start_block..=span.end_block) {
            source_pieces.push(piece.as_str());
            covered_blocks.insert(block_idx);
        }
        let source_text = source_pieces.join("\n");

        valid_spans.push(ValidSpan {
            start_block: span.start_block,
            end_block: span.end_block,
            scalar_start,
            scalar_end,
            source_text,
            outputs: &span.outputs,
        });
    }

    valid_spans.sort_by_key(|s| (s.start_block, s.end_block));

    let slices = valid_spans
        .into_iter()
        .enumerate()
        .map(|(idx, span)| {
            let section_idx = idx as i64;
            let translation_text = span
                .outputs
                .iter()
                .map(|s| strip_micro_markup(s))
                .collect::<Vec<_>>()
                .join("\n");
            RawSectionSlice {
                section_idx,
                scalar_start: span.scalar_start,
                scalar_end: span.scalar_end,
                source_text: span.source_text,
                translation_text,
                baseline_text: baseline_map
                    .and_then(|m| m.get(&(chapter_idx, section_idx)))
                    .cloned(),
            }
        })
        .collect();

    let missing_translatable_blocks = offsets.len().saturating_sub(covered_blocks.len());
    let missing_source_chars = offsets
        .iter()
        .filter(|(block_idx, _)| !covered_blocks.contains(block_idx))
        .map(|(_, (_, _, piece))| piece.chars().count())
        .sum();
    Some(DocIrSlicesAnalysis {
        slices,
        missing_translatable_blocks,
        missing_source_chars,
    })
}

#[cfg(test)]
pub(crate) fn build_raw_slices_from_doc_ir(
    ch: &chapters::Model,
    translation: &chapter_translations::Model,
    baseline_map: Option<&HashMap<(i64, i64), String>>,
) -> Vec<RawSectionSlice> {
    if ch.source_doc_json.trim().is_empty()
        || translation.translation_doc_json.trim().is_empty()
    {
        return Vec::new();
    }
    let source_doc = match serde_json::from_str::<ChapterDocument>(&ch.source_doc_json) {
        Ok(doc) => doc,
        Err(e) => {
            tracing::warn!(
                chapter_id = %ch.id,
                error = %e,
                "failed to deserialize source_doc_json in bench"
            );
            return Vec::new();
        }
    };
    analyze_doc_ir_slices_with_doc(translation, ch.chapter_idx, &source_doc, baseline_map)
        .map(|a| a.slices)
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
async fn evaluate_judge_units_concurrently(
    engine: Arc<JudgeEngine>,
    judge_cache: Option<Arc<Mutex<JudgeCache>>>,
    units: Vec<(usize, usize, AlignedUnit)>,
    source_language: String,
    golden_terms: Vec<GoldenTerm>,
    concurrency: usize,
    run_pairwise_base: bool,
    run_pairwise_ref: bool,
) -> Vec<(usize, usize, UnitJudgeResult)> {
    let sem = Arc::new(Semaphore::new(concurrency.max(1)));
    let source_language = Arc::new(source_language);
    let golden_terms = Arc::new(golden_terms);
    let mut join_set = JoinSet::new();

    for (ch_pos, unit_pos, unit) in units {
        let engine = Arc::clone(&engine);
        let judge_cache = judge_cache.clone();
        let sem = Arc::clone(&sem);
        let source_language = Arc::clone(&source_language);
        let golden_terms = Arc::clone(&golden_terms);

        join_set.spawn(async move {
            let cache_key = compute_unit_cache_key(
                engine.judge_version(),
                engine.provider(),
                engine.model(),
                engine.temperature(),
                &source_language,
                &unit,
                &golden_terms,
                run_pairwise_base,
                run_pairwise_ref,
            );

            let cached = if let Some(ref cache) = judge_cache {
                let guard = cache.lock().await;
                guard.get(&cache_key)
            } else {
                None
            };
            if let Some(res) = cached {
                tracing::info!(
                    chapter = unit.chapter_idx,
                    unit = %unit.label,
                    "bench judge: cache hit"
                );
                return (ch_pos, unit_pos, unit.label, Ok(res));
            }

            let permit = match sem.acquire_owned().await {
                Ok(p) => p,
                Err(e) => {
                    return (
                        ch_pos,
                        unit_pos,
                        unit.label,
                        Err(anyhow::anyhow!("judge semaphore closed: {e}")),
                    );
                }
            };

            tracing::info!(
                chapter = unit.chapter_idx,
                unit = %unit.label,
                "bench judge: evaluating aligned unit"
            );
            let eval_res = engine
                .evaluate_unit(
                    &unit,
                    &source_language,
                    &golden_terms,
                    run_pairwise_base,
                    run_pairwise_ref,
                )
                .await;
            drop(permit);

            if let Ok(ref res) = eval_res
                && let Some(ref cache) = judge_cache
            {
                let mut guard = cache.lock().await;
                if let Err(e) = guard.insert_and_save(cache_key, res.clone()) {
                    tracing::warn!(
                        unit = %unit.label,
                        error = %e,
                        "bench judge: failed to persist cache entry"
                    );
                }
            }

            (ch_pos, unit_pos, unit.label, eval_res)
        });
    }

    let mut completed = Vec::new();
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok((ch_pos, unit_pos, _label, Ok(res))) => {
                completed.push((ch_pos, unit_pos, res));
            }
            Ok((_ch_pos, _unit_pos, label, Err(e))) => {
                tracing::warn!(unit = %label, error = %e, "judge failed on unit");
            }
            Err(e) => {
                tracing::warn!(error = %e, "judge task join failed");
            }
        }
    }

    completed.sort_by_key(|(ch_pos, unit_pos, _)| (*ch_pos, *unit_pos));
    completed
}

#[allow(clippy::too_many_arguments)]
async fn build_report(
    db: &DatabaseConnection,
    novel_id: &str,
    case: &BenchCase,
    tag: &str,
    pipeline_name: &str,
    mode: &str,
    model_name: &str,
    elapsed_secs: f64,
    chapter_filter: Option<&[usize]>,
    ref_chapters: &[(Option<String>, String)],
    baseline_map: Option<&HashMap<(i64, i64), String>>,
    compare_tag: Option<String>,
    judge_engine: Option<Arc<JudgeEngine>>,
    judge_cache: Option<Arc<Mutex<JudgeCache>>>,
    judge_cfg: &JudgeConfig,
) -> Result<BenchRunReport> {
    let novel = novels::Entity::find_by_id(novel_id)
        .one(db)
        .await?
        .context("novel missing when building report")?;

    // TODO(bench): 接 GlossaryEditor
    let glossary: Vec<GlossaryPair> = Vec::new();

    let ch_rows = chapters::Entity::find()
        .filter(chapters::Column::NovelId.eq(novel_id))
        .order_by_asc(chapters::Column::ChapterIdx)
        .all(db)
        .await?;

    let mut chapter_reports = Vec::new();
    let mut metrics = RunMetrics::default();
    let mut ratio_sum = 0.0f64;
    let mut ratio_cnt = 0usize;

    for ch in ch_rows {
        let idx = ch.chapter_idx as usize;
        // 该流水线对这一章的译文行；没有行按空文本 / NO_TRANSLATE 处理。
        let translation = contract::load_chapter_translation(db, &ch.id, pipeline_name)
            .await
            .map_err(|e| anyhow::anyhow!("load chapter translation: {e}"))?
            .unwrap_or_else(|| chapter_translations::Model {
                chapter_id: ch.id.clone(),
                pipeline_name: pipeline_name.to_string(),
                translation_text: String::new(),
                translation_doc_json: String::new(),
                translation_status: chapter_status::NO_TRANSLATE.to_string(),
                translated_title: None,
                updated_at: 0,
            });
        if let Some(allowed) = chapter_filter
            && !allowed.contains(&idx)
        {
            continue;
        }
        let sec_rows = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(&ch.id))
            .order_by_asc(chapter_sections::Column::SectionIdx)
            .all(db)
            .await?;

        let parsed_source_doc: Option<ChapterDocument> = if !ch.source_doc_json.trim().is_empty() {
            match serde_json::from_str::<ChapterDocument>(&ch.source_doc_json) {
                Ok(doc) => Some(doc),
                Err(e) => {
                    tracing::warn!(
                        chapter_id = %ch.id,
                        error = %e,
                        "failed to deserialize source_doc_json in bench"
                    );
                    None
                }
            }
        } else {
            None
        };

        let chapter_source_text: Cow<'_, str> = if ch.source_text.trim().is_empty() {
            if let Some(ref doc) = parsed_source_doc {
                Cow::Owned(doc.to_plain_text())
            } else {
                Cow::Borrowed(ch.source_text.as_str())
            }
        } else {
            Cow::Borrowed(ch.source_text.as_str())
        };

        let ref_pair = ref_chapters.get(idx);
        let ref_full = ref_pair.map(|(_, t)| t.clone());
        let ref_total_chars = ref_full.as_ref().map(|t| t.chars().count()).unwrap_or(0);
        let src_total_chars = (if ch.source_text_scalar_count > 0 {
            ch.source_text_scalar_count as usize
        } else {
            chapter_source_text.chars().count()
        })
        .max(1);

        let any_section_translated = sec_rows
            .iter()
            .any(|s| !s.translation_text.trim().is_empty());

        let ir_analysis = if !any_section_translated && !translation.translation_doc_json.trim().is_empty()
        {
            parsed_source_doc
                .as_ref()
                .and_then(|doc| analyze_doc_ir_slices_with_doc(&translation, ch.chapter_idx, doc, baseline_map))
        } else {
            None
        };
        let synthesized_from_ir = ir_analysis.is_some();
        let missing_ir_blocks = ir_analysis
            .as_ref()
            .map(|a| a.missing_translatable_blocks)
            .unwrap_or(0);
        let missing_ir_source_chars = ir_analysis
            .as_ref()
            .map(|a| a.missing_source_chars)
            .unwrap_or(0);

        let is_ir_chapter = parsed_source_doc.is_some();
        let raw_slices: Vec<RawSectionSlice> = if let Some(analysis) = ir_analysis {
            analysis.slices
        } else {
            sec_rows
                .iter()
                .map(|s| {
                    let (source_text, translation_text) = if is_ir_chapter {
                        (
                            strip_micro_markup(&s.source_text),
                            strip_micro_markup(&s.translation_text),
                        )
                    } else {
                        (s.source_text.clone(), s.translation_text.clone())
                    };
                    RawSectionSlice {
                        section_idx: s.section_idx,
                        scalar_start: s.source_text_scalar_start.max(0) as usize,
                        scalar_end: s.source_text_scalar_end.max(0) as usize,
                        source_text,
                        translation_text,
                        baseline_text: baseline_map
                            .and_then(|m| m.get(&(ch.chapter_idx, s.section_idx)))
                            .cloned(),
                    }
                })
                .collect()
        };

        // 1. 精确对齐单元（优先按小节号 1:1 对齐，供裁判与精读使用）
        let aligned = align_chapter(
            ch.chapter_idx,
            &chapter_source_text,
            &translation.translation_text,
            ref_full.as_deref(),
            &raw_slices,
        );

        let aligned_reports: Vec<AlignedUnitReport> = aligned
            .into_iter()
            .map(|unit| AlignedUnitReport { unit, judge: None })
            .collect();

        // 2. 底层 section / Doc IR span 细粒度硬规则诊断（兼顾整章直翻流水线与失败章统计）
        let mut sec_reports = Vec::new();

        if synthesized_from_ir && (!raw_slices.is_empty() || missing_ir_blocks > 0) {
            for slice in &raw_slices {
                let slice_chars = slice.source_text.chars().count();
                metrics.total_sections += 1;
                metrics.total_source_chars += slice_chars;
                let status = if translation.translation_status == chapter_status::QA_FAILED
                    || slice.translation_text.trim().is_empty()
                {
                    metrics.failed_sections += 1;
                    metrics.missing_source_chars += slice_chars;
                    chapter_section_status::FAILED.to_string()
                } else {
                    metrics.translated_sections += 1;
                    chapter_section_status::TRANSLATED.to_string()
                };

                let diag = analyze_section(
                    &slice.source_text,
                    &slice.translation_text,
                    &case.golden_terms,
                    &case.source_language,
                );
                accumulate_diag(&mut metrics, &diag, &mut ratio_sum, &mut ratio_cnt);

                let reference_slice = ref_full.as_ref().map(|full| {
                    let start_f = (slice.scalar_start as f64) / (src_total_chars as f64);
                    let end_f = (slice.scalar_end as f64) / (src_total_chars as f64);
                    let rs =
                        ((start_f * ref_total_chars as f64).floor() as usize).min(ref_total_chars);
                    let re =
                        ((end_f * ref_total_chars as f64).ceil() as usize).min(ref_total_chars);
                    slice_by_scalar_range(full, rs, re)
                });

                sec_reports.push(SectionReport {
                    section_idx: slice.section_idx,
                    section_id: format!("span:{}:{}", ch.id, slice.section_idx),
                    status,
                    source_text: slice.source_text.clone(),
                    translation_text: slice.translation_text.clone(),
                    reference_slice,
                    baseline_text: slice.baseline_text.clone(),
                    diagnostics: diag,
                });
            }
            if missing_ir_blocks > 0 {
                metrics.total_sections += missing_ir_blocks;
                metrics.failed_sections += missing_ir_blocks;
                metrics.total_source_chars += missing_ir_source_chars;
                metrics.missing_source_chars += missing_ir_source_chars;
            }
        } else if !any_section_translated && !translation.translation_text.trim().is_empty() {
            let ch_chars = chapter_source_text.chars().count();
            metrics.total_sections += 1;
            metrics.total_source_chars += ch_chars;
            if translation.translation_status == chapter_status::TRANSLATED {
                metrics.translated_sections += 1;
            } else if translation.translation_status == chapter_status::QA_FAILED {
                metrics.failed_sections += 1;
                metrics.missing_source_chars += ch_chars;
            }
            let diag = analyze_section(
                &chapter_source_text,
                &translation.translation_text,
                &case.golden_terms,
                &case.source_language,
            );
            accumulate_diag(&mut metrics, &diag, &mut ratio_sum, &mut ratio_cnt);
            let baseline_text = baseline_map
                .and_then(|m| m.get(&(ch.chapter_idx, 0)))
                .cloned();
            sec_reports.push(SectionReport {
                section_idx: 0,
                section_id: format!("chapter:{}", ch.id),
                status: translation.translation_status.clone(),
                source_text: chapter_source_text.into_owned(),
                translation_text: translation.translation_text.clone(),
                reference_slice: ref_full.clone(),
                baseline_text,
                diagnostics: diag,
            });
        } else if !any_section_translated
            && translation.translation_text.trim().is_empty()
            && sec_rows.is_empty()
        {
            if ch.chapter_kind == chapter_kind::STORY {
                let ch_chars = chapter_source_text.chars().count();
                metrics.total_sections += 1;
                metrics.failed_sections += 1;
                metrics.total_source_chars += ch_chars;
                metrics.missing_source_chars += ch_chars;
                let diag = analyze_section(
                    &chapter_source_text,
                    "",
                    &case.golden_terms,
                    &case.source_language,
                );
                sec_reports.push(SectionReport {
                    section_idx: 0,
                    section_id: format!("chapter:{}", ch.id),
                    status: translation.translation_status.clone(),
                    source_text: chapter_source_text.into_owned(),
                    translation_text: String::new(),
                    reference_slice: ref_full.clone(),
                    baseline_text: baseline_map
                        .and_then(|m| m.get(&(ch.chapter_idx, 0)))
                        .cloned(),
                    diagnostics: diag,
                });
            }
        } else {
            for s in sec_rows {
                let (source_text, translation_text) = if is_ir_chapter {
                    (
                        strip_micro_markup(&s.source_text),
                        strip_micro_markup(&s.translation_text),
                    )
                } else {
                    (s.source_text, s.translation_text)
                };

                let sec_chars = source_text.chars().count();
                metrics.total_sections += 1;
                metrics.total_source_chars += sec_chars;
                if s.translation_status == chapter_section_status::TRANSLATED {
                    metrics.translated_sections += 1;
                    if translation_text.trim().is_empty() {
                        metrics.missing_source_chars += sec_chars;
                    }
                } else if s.translation_status == chapter_section_status::FAILED {
                    metrics.failed_sections += 1;
                    metrics.missing_source_chars += sec_chars;
                } else if translation_text.trim().is_empty() {
                    metrics.missing_source_chars += sec_chars;
                }

                let diag = analyze_section(
                    &source_text,
                    &translation_text,
                    &case.golden_terms,
                    &case.source_language,
                );
                accumulate_diag(&mut metrics, &diag, &mut ratio_sum, &mut ratio_cnt);

                let reference_slice = ref_full.as_ref().map(|full| {
                    let start_f =
                        (s.source_text_scalar_start.max(0) as f64) / (src_total_chars as f64);
                    let end_f =
                        (s.source_text_scalar_end.max(0) as f64) / (src_total_chars as f64);
                    let rs =
                        ((start_f * ref_total_chars as f64).floor() as usize).min(ref_total_chars);
                    let re =
                        ((end_f * ref_total_chars as f64).ceil() as usize).min(ref_total_chars);
                    slice_by_scalar_range(full, rs, re)
                });

                let baseline_text = baseline_map
                    .and_then(|m| m.get(&(ch.chapter_idx, s.section_idx)))
                    .cloned();

                sec_reports.push(SectionReport {
                    section_idx: s.section_idx,
                    section_id: s.id,
                    status: s.translation_status,
                    source_text,
                    translation_text,
                    reference_slice,
                    baseline_text,
                    diagnostics: diag,
                });
            }
        }

        chapter_reports.push(ChapterReport {
            chapter_idx: ch.chapter_idx,
            title: ch.title.unwrap_or_else(|| format!("Chapter {}", ch.chapter_idx)),
            status: translation.translation_status,
            reference_title: ref_pair.and_then(|(t, _)| t.clone()),
            reference_full_text: ref_full,
            aligned_units: aligned_reports,
            sections: sec_reports,
        });
    }

    if ratio_cnt > 0 {
        metrics.avg_length_ratio = ratio_sum / (ratio_cnt as f64);
    }
    metrics.compute_hard_score();

    let mut all_unit_judge_results = Vec::new();
    if let Some(ref engine) = judge_engine {
        let mut pending_units: Vec<(usize, usize, AlignedUnit)> = Vec::new();
        'collect: for (ch_pos, ch_report) in chapter_reports.iter().enumerate() {
            for (unit_pos, item) in ch_report.aligned_units.iter().enumerate() {
                if item.unit.translation_text.trim().is_empty() {
                    continue;
                }
                if judge_cfg.max_units > 0 && pending_units.len() >= judge_cfg.max_units {
                    break 'collect;
                }
                pending_units.push((ch_pos, unit_pos, item.unit.clone()));
            }
        }

        if !pending_units.is_empty() {
            let judged = evaluate_judge_units_concurrently(
                Arc::clone(engine),
                judge_cache,
                pending_units,
                case.source_language.clone(),
                case.golden_terms.clone(),
                judge_cfg.concurrency,
                judge_cfg.pairwise_enabled,
                judge_cfg.pairwise_vs_reference,
            )
            .await;

            for (ch_pos, unit_pos, res) in judged {
                if let Some(slot) = chapter_reports
                    .get_mut(ch_pos)
                    .and_then(|c| c.aligned_units.get_mut(unit_pos))
                {
                    slot.judge = Some(res.clone());
                }
                all_unit_judge_results.push(res);
            }
        }
    }

    let judge_summary: Option<JudgeSummary> =
        match (judge_engine.as_deref(), all_unit_judge_results.is_empty()) {
            (Some(engine), false) => {
                Some(engine.aggregate(&all_unit_judge_results, compare_tag.as_deref()))
            }
            _ => None,
        };

    Ok(BenchRunReport {
        case_name: case.name.clone(),
        case_title: case.title.clone(),
        tag: tag.to_string(),
        pipeline: pipeline_name.to_string(),
        generated_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        mode: mode.to_string(),
        model: model_name.to_string(),
        elapsed_secs,
        source_language: novel.source_language,
        metrics,
        judge: judge_summary,
        glossary,
        chapters: chapter_reports,
        compare_tag,
    })
}

fn accumulate_diag(
    metrics: &mut RunMetrics,
    diag: &metrics::SectionDiagnostics,
    ratio_sum: &mut f64,
    ratio_cnt: &mut usize,
) {
    if diag.unbalanced_quotes {
        metrics.unbalanced_quote_sections += 1;
    }
    metrics.unbalanced_punct_hits += diag.unbalanced_punctuation.len();
    if diag.copy_suspect {
        metrics.copy_suspect_sections += 1;
    }
    if diag.repeat_suspect {
        metrics.repeat_suspect_sections += 1;
    }
    metrics.romaji_honorific_hits += diag.romaji_honorifics.len();
    metrics.kana_leak_hits += diag.kana_leaks.len();
    metrics.glossary_source_leak_hits += diag.glossary_source_leaks.len();
    metrics.glossary_target_miss_hits += diag.glossary_target_misses.len();
    metrics.colloquial_hint_hits += diag.colloquial_hints.len();
    if diag.length_ratio > 0.0 {
        *ratio_sum += diag.length_ratio;
        *ratio_cnt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use common::doc_ir::{ChapterDocument, ChapterKind, DOC_IR_SCHEMA_VERSION, DocBlock};
    use common::pipeline_state::PipelineStateStore;
    use translate::contract::{ChapterTranslationOutput, TranslationSpan};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let path = std::env::temp_dir().join(format!("{}_{}", prefix, Uuid::now_v7()));
            std::fs::create_dir_all(&path).expect("create temp test dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dummy_case(name: &str) -> BenchCase {
        BenchCase {
            name: name.into(),
            title: name.into(),
            description: String::new(),
            source_language: "Japanese".to_string(),
            source_epub: String::new(),
            reference_epub: None,
            reference_chapter_offset: 0,
            default_chapters: vec![0],
            style_tags: vec![],
            golden_terms: vec![],
        }
    }

    #[tokio::test]
    async fn shoshimin_source_and_ref_chapter0_align_to_6_subsections() {
        let root = bench_root();
        let case = load_case(&root, "shoshimin").expect("load shoshimin case");
        let src_path = case.resolve_source(&root);
        assert!(src_path.exists(), "missing {}", src_path.display());

        let parsed_src = parser::parse_novel(&src_path, "epub")
            .await
            .expect("parse shoshimin-src.epub");
        let src_stories: Vec<_> = parsed_src
            .chapters
            .into_iter()
            .filter(|c| c.doc.kind == ChapterKind::Story)
            .collect();
        assert!(
            !src_stories.is_empty(),
            "shoshimin-src should have Story chapters"
        );
        let src_subs = align::split_by_subsections(&src_stories[0].source_text);
        let src_nums: Vec<usize> = src_subs.iter().map(|s| s.number).collect();
        assert_eq!(
            src_nums,
            vec![1, 2, 3, 4, 5, 6],
            "shoshimin-src Ch.0 should split into 6 subsections"
        );

        let ref_chapters = load_reference_chapters(&case, &root)
            .await
            .expect("load shoshimin reference chapters");
        assert!(
            !ref_chapters.is_empty(),
            "shoshimin-ref should have reference chapters"
        );
        let ref_subs = align::split_by_subsections(&ref_chapters[0].1);
        let ref_nums: Vec<usize> = ref_subs.iter().map(|s| s.number).collect();
        assert_eq!(
            ref_nums,
            vec![1, 2, 3, 4, 5, 6],
            "shoshimin-ref Ch.0 should split into 6 subsections"
        );
    }

    #[test]
    fn build_raw_slices_from_doc_ir_supports_1to1_and_nm_spans() {
        let doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "第一章".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "「<ruby>小鳩<rt>こばと</rt></ruby>くん」".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "<em>放課後</em>の道。".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 3,
                    text: "マカロンを一つ。".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        let source_text = doc.to_plain_text();
        let source_doc_json = serde_json::to_string(&doc).expect("serialize source_doc");

        // Span 0: 1:1 heading (0..=0)
        // Span 1: 1:1 paragraph (1..=1)
        // Span 2: N:M span merging blocks 2..=3 into 3 outputs
        let out = ChapterTranslationOutput {
            schema_version: DOC_IR_SCHEMA_VERSION,
            pipeline_name: "ir_only_pipe".into(),
            translated_title: Some("第一章".into()),
            spans: vec![
                TranslationSpan {
                    start_block: 0,
                    end_block: 0,
                    outputs: vec!["<strong>第一章</strong>".into()],
                },
                TranslationSpan {
                    start_block: 1,
                    end_block: 1,
                    outputs: vec!["“小鸠君”".into()],
                },
                TranslationSpan {
                    start_block: 2,
                    end_block: 3,
                    outputs: vec![
                        "<em>放学后</em>的路上。".into(),
                        "买了一个马卡龙。".into(),
                        "两人慢慢走着。".into(),
                    ],
                },
            ],
            footnotes: BTreeMap::new(),
        };
        let translation_doc_json = serde_json::to_string(&out).expect("serialize output");

        let ch = chapters::Model {
            id: "ch_ir_1".into(),
            novel_id: "n_ir_1".into(),
            chapter_idx: 2,
            title: Some("第一章".into()),
            chapter_kind: chapter_kind::STORY.into(),
            source_text: source_text.clone(),
            normalized_text: source_text.clone(),
            source_doc_json,
            source_text_scalar_count: source_text.chars().count() as i64,
            summary: None,
        };
        let translation = chapter_translations::Model {
            chapter_id: ch.id.clone(),
            pipeline_name: "ir_only".into(),
            translated_title: Some("第一章".into()),
            translation_text: "第一章\n\n“小鸠君”\n\n放学后的路上。\n\n买了一个马卡龙。\n\n两人慢慢走着。".into(),
            translation_doc_json,
            translation_status: chapter_status::TRANSLATED.into(),
            updated_at: 0,
        };

        let mut baseline = HashMap::new();
        baseline.insert((2, 2), "基线译文".to_string());

        let slices = build_raw_slices_from_doc_ir(&ch, &translation, Some(&baseline));
        assert_eq!(slices.len(), 3);

        // Slice 0: "第一章" -> scalars [0, 3)
        assert_eq!(slices[0].section_idx, 0);
        assert_eq!(slices[0].scalar_start, 0);
        assert_eq!(slices[0].scalar_end, 3);
        assert_eq!(slices[0].source_text, "第一章");
        assert_eq!(slices[0].translation_text, "第一章");
        assert_eq!(slices[0].baseline_text, None);

        // Slice 1: "「小鳩くん」" -> scalars [4, 10)
        assert_eq!(slices[1].section_idx, 1);
        assert_eq!(slices[1].scalar_start, 4);
        assert_eq!(slices[1].scalar_end, 10);
        assert_eq!(slices[1].source_text, "「小鳩くん」");
        assert_eq!(slices[1].translation_text, "“小鸠君”");

        // Slice 2: blocks 2..=3 ("放課後の道。\nマカロンを一つ。") -> scalars [11, 26)
        assert_eq!(slices[2].section_idx, 2);
        assert_eq!(slices[2].scalar_start, 11);
        assert_eq!(slices[2].scalar_end, source_text.chars().count());
        assert_eq!(slices[2].source_text, "放課後の道。\nマカロンを一つ。");
        assert_eq!(
            slices[2].translation_text,
            "放学后的路上。\n买了一个马卡龙。\n两人慢慢走着。"
        );
        assert_eq!(slices[2].baseline_text.as_deref(), Some("基线译文"));
    }

    #[test]
    fn build_raw_slices_sorts_unsorted_spans_drops_invalid_and_uses_doc_ir_offsets() {
        let doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "第一章".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "段落一。".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "段落二。".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        // Intentionally unsorted spans + an out-of-range invalid span + an inverted span
        let out = ChapterTranslationOutput {
            schema_version: DOC_IR_SCHEMA_VERSION,
            pipeline_name: "ir_unsorted".into(),
            translated_title: None,
            spans: vec![
                TranslationSpan {
                    start_block: 99,
                    end_block: 99,
                    outputs: vec!["越界".into()],
                },
                TranslationSpan {
                    start_block: 1,
                    end_block: 2,
                    outputs: vec!["合段译文".into()],
                },
                TranslationSpan {
                    start_block: 2,
                    end_block: 1,
                    outputs: vec!["倒置".into()],
                },
                TranslationSpan {
                    start_block: 0,
                    end_block: 0,
                    outputs: vec!["第一章".into()],
                },
            ],
            footnotes: BTreeMap::new(),
        };

        // Even with drifted/empty ch.source_text, source_text comes directly from offsets.range(...)
        let ch = chapters::Model {
            id: "ch_unsorted".into(),
            novel_id: "n_unsorted".into(),
            chapter_idx: 0,
            title: Some("第一章".into()),
            chapter_kind: chapter_kind::STORY.into(),
            source_text: String::new(),
            normalized_text: String::new(),
            source_doc_json: serde_json::to_string(&doc).expect("serialize doc"),
            source_text_scalar_count: 0,
            summary: None,
        };
        let translation = chapter_translations::Model {
            chapter_id: ch.id.clone(),
            pipeline_name: "bootstrap_qa".into(),
            translated_title: None,
            translation_text: String::new(),
            translation_doc_json: serde_json::to_string(&out).expect("serialize out"),
            translation_status: chapter_status::TRANSLATED.into(),
            updated_at: 0,
        };

        let slices = build_raw_slices_from_doc_ir(&ch, &translation, None);
        assert_eq!(slices.len(), 2, "invalid spans must be filtered out");
        assert_eq!(slices[0].section_idx, 0);
        assert_eq!(slices[0].source_text, "第一章");
        assert_eq!(slices[0].translation_text, "第一章");
        assert_eq!(slices[1].section_idx, 1);
        assert_eq!(slices[1].source_text, "段落一。\n段落二。");
        assert_eq!(slices[1].translation_text, "合段译文");
    }

    #[tokio::test]
    async fn build_report_handles_reuse_db_partial_spans_missing_source_text_and_failed_ir_chapter() {
        let tmp = TempDir::new("elab_bench_ir_report");
        let db_path = tmp.path().join("bench.db");
        let conn = db::init_db(&format!("sqlite:{}?mode=rwc", db_path.display()))
            .await
            .expect("init temp db");

        let now = chrono::Utc::now().timestamp();
        let novel_id = "n_ir_only";
        novels::ActiveModel {
            id: Set(novel_id.into()),
            user_id: Set("u_bench".into()),
            folder_id: Set(None),
            title: Set("IR Only Test".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("ir.epub".into()),
            storage_path: Set("ir.epub".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(Some("Japanese".into())),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert novel");

        let doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "第一段落の本文です。".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "第二段落の本文です。".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "第三段落の本文です。".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        let source_text = doc.to_plain_text();
        let out_full = ChapterTranslationOutput {
            schema_version: DOC_IR_SCHEMA_VERSION,
            pipeline_name: "ir_only".into(),
            translated_title: Some("第一章".into()),
            spans: vec![
                TranslationSpan {
                    start_block: 0,
                    end_block: 0,
                    outputs: vec!["第一段的正文。".into()],
                },
                TranslationSpan {
                    start_block: 1,
                    end_block: 2,
                    outputs: vec!["第二段与第三段合并后的正文。".into()],
                },
            ],
            footnotes: BTreeMap::new(),
        };

        // Ch 0: IR-only with stale untranslated chapter_sections (simulates reuse_db + reset_target_chapters)
        // AND empty ch.source_text to verify fallback to source_doc.to_plain_text()
        chapters::ActiveModel {
            id: Set("ch_ir_only_0".into()),
            novel_id: Set(novel_id.into()),
            chapter_idx: Set(0),
            title: Set(Some("第一章".into())),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(String::new()),
            normalized_text: Set(String::new()),
            source_doc_json: Set(serde_json::to_string(&doc).expect("serialize doc")),
            source_text_scalar_count: Set(0),
            summary: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert ch0");

        chapter_translations::ActiveModel {
            chapter_id: Set("ch_ir_only_0".into()),
            pipeline_name: Set("ir_only".into()),
            translation_text: Set("第一段的正文。\n\n第二段与第三段合并后的正文。".into()),
            translation_doc_json: Set(serde_json::to_string(&out_full).expect("serialize out")),
            translation_status: Set(chapter_status::TRANSLATED.into()),
            translated_title: Set(Some("第一章".into())),
            updated_at: Set(0),
        }
        .insert(&conn)
        .await
        .expect("insert translation");

        chapter_sections::ActiveModel {
            id: Set("sec_stale_0".into()),
            chapter_id: Set("ch_ir_only_0".into()),
            novel_id: Set(novel_id.into()),
            section_idx: Set(0),
            source_text_scalar_start: Set(0),
            source_text_scalar_end: Set(5),
            source_text: Set("stale".into()),
            source_text_scalar_count: Set(5),
            status: Set("active".into()),
            translation_text: Set(String::new()),
            translation_status: Set(chapter_section_status::NO_TRANSLATE.into()),
            created_at: Set(now),
        }
        .insert(&conn)
        .await
        .expect("insert stale untranslated section");

        let case = dummy_case("ir-only");
        let judge_cfg = JudgeConfig::default();

        let report_ch0 = build_report(
            &conn,
            novel_id,
            &case,
            "ir-test",
            "ir_only",
            "live",
            "mock",
            1.0,
            Some(&[0]),
            &[],
            None,
            None,
            None,
            None,
            &judge_cfg,
        )
        .await
        .expect("build_report succeeds for reuse_db IR-only chapter");

        assert_eq!(report_ch0.chapters.len(), 1);
        assert_eq!(
            report_ch0.chapters[0].sections.len(),
            2,
            "reuse_db with reset chapter_sections must still evaluate Doc IR spans"
        );
        assert_eq!(report_ch0.metrics.total_sections, 2);
        assert_eq!(report_ch0.metrics.translated_sections, 2);
        assert_eq!(report_ch0.metrics.failed_sections, 0);
        assert!(report_ch0.metrics.total_source_chars > 0);
        assert_eq!(report_ch0.metrics.missing_source_chars, 0);
        assert_eq!(report_ch0.chapters[0].aligned_units.len(), 2);
        assert_eq!(
            report_ch0.chapters[0].sections[0].section_id,
            "span:ch_ir_only_0:0"
        );
        assert_eq!(
            report_ch0.chapters[0].sections[1].source_text,
            "第二段落の本文です。\n第三段落の本文です。"
        );

        // Ch 1: partial-span IR chapter (3 translatable blocks, only block 0 covered -> 2 missing failed)
        let out_partial = ChapterTranslationOutput {
            schema_version: DOC_IR_SCHEMA_VERSION,
            pipeline_name: "ir_only".into(),
            translated_title: None,
            spans: vec![TranslationSpan {
                start_block: 0,
                end_block: 0,
                outputs: vec!["第一段的正文。".into()],
            }],
            footnotes: BTreeMap::new(),
        };
        chapters::ActiveModel {
            id: Set("ch_ir_partial_1".into()),
            novel_id: Set(novel_id.into()),
            chapter_idx: Set(1),
            title: Set(Some("第二章".into())),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(source_text.clone()),
            normalized_text: Set(source_text.clone()),
            source_doc_json: Set(serde_json::to_string(&doc).expect("serialize doc")),
            source_text_scalar_count: Set(source_text.chars().count() as i64),
            summary: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert ch1");

        chapter_translations::ActiveModel {
            chapter_id: Set("ch_ir_partial_1".into()),
            pipeline_name: Set("ir_only".into()),
            translation_text: Set("第一段的正文。".into()),
            translation_doc_json: Set(serde_json::to_string(&out_partial).expect("serialize out")),
            translation_status: Set(chapter_status::TRANSLATED.into()),
            translated_title: Set(None),
            updated_at: Set(0),
        }
        .insert(&conn)
        .await
        .expect("insert translation");

        let report_partial = build_report(
            &conn,
            novel_id,
            &case,
            "ir-partial",
            "ir_only",
            "live",
            "mock",
            1.0,
            Some(&[1]),
            &[],
            None,
            None,
            None,
            None,
            &judge_cfg,
        )
        .await
        .expect("build_report succeeds for partial IR chapter");

        assert_eq!(report_partial.metrics.total_sections, 3);
        assert_eq!(report_partial.metrics.translated_sections, 1);
        assert_eq!(report_partial.metrics.failed_sections, 2);
        assert_eq!(report_partial.metrics.total_source_chars, 30);
        assert_eq!(report_partial.metrics.missing_source_chars, 20);
        assert!(
            report_partial.metrics.hard_score < 100.0,
            "missing translatable blocks must penalize hard_score, got {}",
            report_partial.metrics.hard_score
        );

        // Ch 2: completely failed IR chapter (0 chapter_sections, empty translation_doc_json & translation_text)
        chapters::ActiveModel {
            id: Set("ch_ir_failed_2".into()),
            novel_id: Set(novel_id.into()),
            chapter_idx: Set(2),
            title: Set(Some("第三章".into())),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(source_text.clone()),
            normalized_text: Set(source_text.clone()),
            source_doc_json: Set(serde_json::to_string(&doc).expect("serialize doc")),
            source_text_scalar_count: Set(source_text.chars().count() as i64),
            summary: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert ch2");

        chapter_translations::ActiveModel {
            chapter_id: Set("ch_ir_failed_2".into()),
            pipeline_name: Set("ir_only".into()),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::QA_FAILED.into()),
            translated_title: Set(None),
            updated_at: Set(0),
        }
        .insert(&conn)
        .await
        .expect("insert translation");

        let report_failed = build_report(
            &conn,
            novel_id,
            &case,
            "ir-failed",
            "ir_only",
            "live",
            "mock",
            1.0,
            Some(&[2]),
            &[],
            None,
            None,
            None,
            None,
            &judge_cfg,
        )
        .await
        .expect("build_report succeeds for completely failed IR chapter");

        assert_eq!(report_failed.metrics.total_sections, 1);
        assert_eq!(report_failed.metrics.translated_sections, 0);
        assert_eq!(report_failed.metrics.failed_sections, 1);
        assert_eq!(
            report_failed.metrics.total_source_chars,
            source_text.chars().count()
        );
        assert_eq!(
            report_failed.metrics.missing_source_chars,
            report_failed.metrics.total_source_chars
        );
        assert!(
            report_failed.metrics.hard_score < 100.0,
            "completely failed IR chapter must penalize hard_score, got {}",
            report_failed.metrics.hard_score
        );

        drop(conn);
    }

    #[tokio::test]
    async fn import_epub_imports_only_story_chapters_with_doc_ir_and_zero_sections() {
        let tmp = TempDir::new("elab_bench_import");
        let db_path = tmp.path().join("bench.db");
        let conn = db::init_db(&format!("sqlite:{}?mode=rwc", db_path.display()))
            .await
            .expect("init temp db");

        let root = bench_root();
        let case = load_case(&root, "shoshimin").expect("load shoshimin case");
        let src_path = case.resolve_source(&root);

        let novel_id = import_epub(&conn, &src_path)
            .await
            .expect("import shoshimin-src.epub");

        let novel = novels::Entity::find_by_id(&novel_id)
            .one(&conn)
            .await
            .expect("query novel")
            .expect("novel exists");
        assert_eq!(novel.source_language.as_deref(), Some("Japanese"));

        let ch_rows = chapters::Entity::find()
            .filter(chapters::Column::NovelId.eq(&novel_id))
            .order_by_asc(chapters::Column::ChapterIdx)
            .all(&conn)
            .await
            .expect("query chapters");
        assert!(ch_rows.len() >= 4, "expected >= 4 story chapters");
        for (i, ch) in ch_rows.iter().enumerate() {
            assert_eq!(ch.chapter_idx, i as i64);
            assert_eq!(ch.chapter_kind, chapter_kind::STORY);
            assert!(!ch.source_doc_json.trim().is_empty());
            let doc: ChapterDocument =
                serde_json::from_str(&ch.source_doc_json).expect("valid source_doc_json");
            assert_eq!(doc.kind, ChapterKind::Story);
        }

        // Per-pipeline translations start empty: import must not create any
        // chapter_translations row (no row == untranslated).
        let translation_rows = chapter_translations::Entity::find()
            .filter(chapter_translations::Column::ChapterId.is_in(
                ch_rows.iter().map(|c| c.id.clone()),
            ))
            .all(&conn)
            .await
            .expect("query chapter_translations");
        assert!(translation_rows.is_empty());

        let sec_rows = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::NovelId.eq(&novel_id))
            .all(&conn)
            .await
            .expect("query sections");
        assert!(
            sec_rows.is_empty(),
            "import_epub must not eagerly create chapter_sections"
        );

        drop(conn);
    }

    #[tokio::test]
    async fn reset_selected_story_chapters_clears_chapter_pipeline_states_and_preserves_skipped() {
        let tmp = TempDir::new("elab_bench_reset");
        let db_path = tmp.path().join("bench.db");
        let conn = db::init_db(&format!("sqlite:{}?mode=rwc", db_path.display()))
            .await
            .expect("init temp db");

        let now = chrono::Utc::now().timestamp();
        let novel_id = "n_reset";
        novels::ActiveModel {
            id: Set(novel_id.into()),
            user_id: Set("u_bench".into()),
            folder_id: Set(None),
            title: Set("Reset Test".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("r.epub".into()),
            storage_path: Set("r.epub".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert novel");

        // Ch 0: Illustration (skipped) must NOT be reset to no_translate
        chapters::ActiveModel {
            id: Set("ch_illus".into()),
            novel_id: Set(novel_id.into()),
            chapter_idx: Set(0),
            title: Set(Some("口絵".into())),
            chapter_kind: Set(chapter_kind::ILLUSTRATION.into()),
            source_text: Set(String::new()),
            normalized_text: Set(String::new()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(0),
            summary: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert illus ch");
        chapter_translations::ActiveModel {
            chapter_id: Set("ch_illus".into()),
            pipeline_name: Set("pipe_x".into()),
            translation_text: Set("口絵".into()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::TRANSLATED.into()),
            translated_title: Set(None),
            updated_at: Set(now),
        }
        .insert(&conn)
        .await
        .expect("insert illus translation");

        // Ch 1: Story chapter with translation_doc_json, translated_title, section, and chapter pipeline_state
        chapters::ActiveModel {
            id: Set("ch_story".into()),
            novel_id: Set(novel_id.into()),
            chapter_idx: Set(1),
            title: Set(Some("Ch1".into())),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set("src".into()),
            normalized_text: Set("src".into()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(3),
            summary: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert story ch");

        chapter_translations::ActiveModel {
            chapter_id: Set("ch_story".into()),
            pipeline_name: Set("pipe_x".into()),
            translation_text: Set("译文".into()),
            translation_doc_json: Set("{\"spans\":[]}".into()),
            translation_status: Set(chapter_status::TRANSLATED.into()),
            translated_title: Set(Some("第一章".into())),
            updated_at: Set(0),
        }
        .insert(&conn)
        .await
        .expect("insert translation");

        chapter_sections::ActiveModel {
            id: Set("sec_story".into()),
            chapter_id: Set("ch_story".into()),
            novel_id: Set(novel_id.into()),
            section_idx: Set(0),
            source_text_scalar_start: Set(0),
            source_text_scalar_end: Set(3),
            source_text: Set("src".into()),
            source_text_scalar_count: Set(3),
            status: Set("active".into()),
            translation_text: Set("译文".into()),
            translation_status: Set(chapter_section_status::TRANSLATED.into()),
            created_at: Set(now),
        }
        .insert(&conn)
        .await
        .expect("insert story section");

        PipelineStateStore::put_json(
            &conn,
            novel_id,
            "pipe_x",
            "chapter",
            "ch_story",
            "draft_state",
            &serde_json::json!({ "v": 1 }),
        )
        .await
        .expect("put chapter pipeline_state");
        PipelineStateStore::put_json(
            &conn,
            novel_id,
            "pipe_x",
            "novel",
            novel_id,
            "glossary_state",
            &serde_json::json!({ "keep": true }),
        )
        .await
        .expect("put novel pipeline_state");

        reset_selected_story_chapters(&conn, novel_id, "pipe_x", &[0, 1])
            .await
            .expect("reset selected story chapters");

        // Illustration chapters are not touched by reset: their translation row survives.
        let illus = contract::load_chapter_translation(&conn, "ch_illus", "pipe_x")
            .await
            .expect("load illus translation")
            .expect("illustration translation row must be preserved by reset");
        assert_eq!(illus.translation_status, chapter_status::TRANSLATED);
        // Story chapter's "pipe_x" translation row is deleted on reset.
        assert!(
            contract::load_chapter_translation(&conn, "ch_story", "pipe_x")
                .await
                .expect("load story translation")
                .is_none()
        );

        let sec = chapter_sections::Entity::find_by_id("sec_story")
            .one(&conn)
            .await
            .expect("query section")
            .expect("section exists");
        assert_eq!(sec.translation_status, chapter_section_status::NO_TRANSLATE);
        assert_eq!(sec.translation_text, "");

        let ch_state: Option<serde_json::Value> = PipelineStateStore::get_json(
            &conn, novel_id, "pipe_x", "chapter", "ch_story", "draft_state",
        )
        .await
        .expect("query chapter state");
        assert_eq!(
            ch_state, None,
            "chapter-scoped pipeline_states must be cleared on reset"
        );

        let novel_state: Option<serde_json::Value> = PipelineStateStore::get_json(
            &conn,
            novel_id,
            "pipe_x",
            "novel",
            novel_id,
            "glossary_state",
        )
        .await
        .expect("query novel state");
        assert_eq!(
            novel_state,
            Some(serde_json::json!({ "keep": true })),
            "novel-scoped pipeline_states must remain intact"
        );

        drop(conn);
    }

    #[tokio::test]
    async fn open_from_db_snapshot_upgrades_pre_migration_db_with_active_wal_without_mutating_source() {
        use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

        let tmp = TempDir::new("elab_bench_from_db");
        let out_dir = tmp.path().join("run_out");
        std::fs::create_dir_all(&out_dir).expect("create out_dir");
        let legacy_path = tmp.path().join("legacy_baseline.db");

        // Build a DB, disable autocheckpoint, and roll back migration 20261213000001
        // WITHOUT calling wal_checkpoint so uncommitted WAL frames remain exclusively in `-wal`.
        let src_conn = db::init_db(&format!("sqlite:{}?mode=rwc", legacy_path.display()))
            .await
            .expect("init db");
        for sql in [
            "PRAGMA wal_autocheckpoint = 0",
            "DROP TABLE pipeline_states",
            "ALTER TABLE chapters DROP COLUMN chapter_kind",
            "ALTER TABLE chapters DROP COLUMN translated_title",
            "ALTER TABLE chapters DROP COLUMN source_doc_json",
            "ALTER TABLE chapters DROP COLUMN translation_doc_json",
            "ALTER TABLE translation_jobs DROP COLUMN pipeline_name",
            "ALTER TABLE translation_jobs DROP COLUMN progress_total",
            "ALTER TABLE translation_jobs DROP COLUMN progress_done",
            "ALTER TABLE translation_jobs DROP COLUMN progress_unit",
            "DELETE FROM _sqlx_migrations WHERE version = 20261213000001",
            "INSERT INTO novels (id, user_id, title, format, source_filename, storage_path, filesize_bytes) \
             VALUES ('n_old', 'u_old', 'Old Book', 'epub', 'old.epub', 'old.epub', 10)",
            "INSERT INTO chapters (id, novel_id, idx, title, source_text, normalized_text, source_text_scalar_count) \
             VALUES ('ch_old_wal', 'n_old', 0, 'Old WAL Ch0', 'hello wal', 'hello wal', 9)",
        ] {
            src_conn
                .execute(Statement::from_string(DatabaseBackend::Sqlite, sql))
                .await
                .unwrap_or_else(|e| panic!("rollback sql `{sql}` failed: {e}"));
        }

        let src_wal = append_os_suffix(&legacy_path, "-wal");
        assert!(
            src_wal.is_file() && std::fs::metadata(&src_wal).expect("wal meta").len() > 0,
            "expected non-empty active -wal file before snapshot copy"
        );

        // Seed stale destination sidecars to confirm copy_sqlite_snapshot clears them first
        let dst_db = out_dir.join("from_db_snapshot.db");
        std::fs::write(append_os_suffix(&dst_db, "-wal"), b"stale wal").expect("write stale wal");
        std::fs::write(append_os_suffix(&dst_db, "-shm"), b"stale shm").expect("write stale shm");

        let original_db_bytes = std::fs::read(&legacy_path).expect("read original legacy db");
        let original_wal_bytes = std::fs::read(&src_wal).expect("read original legacy wal");

        let snapshot_conn = open_from_db_snapshot(&legacy_path, &out_dir)
            .await
            .expect("open_from_db_snapshot must replay -wal and migrate temp copy cleanly");

        let ch = chapters::Entity::find_by_id("ch_old_wal")
            .one(&snapshot_conn)
            .await
            .expect("query migrated snapshot")
            .expect("WAL-only legacy chapter must survive snapshot copy");
        assert_eq!(ch.source_text, "hello wal");
        assert_eq!(ch.chapter_kind, chapter_kind::STORY);
        assert_eq!(ch.source_doc_json, "");
        assert!(dst_db.is_file());

        let after_db_bytes = std::fs::read(&legacy_path).expect("re-read original legacy db");
        let after_wal_bytes = std::fs::read(&src_wal).expect("re-read original legacy wal");
        assert_eq!(
            original_db_bytes, after_db_bytes,
            "original from_db snapshot must never be mutated"
        );
        assert_eq!(
            original_wal_bytes, after_wal_bytes,
            "original from_db -wal must never be mutated"
        );

        drop(snapshot_conn);
        src_conn.close().await.expect("close source db");
    }

    #[tokio::test]
    async fn build_report_strips_micro_markup_for_ir_sections_and_preserves_legacy() {
        let tmp = TempDir::new("elab_bench_strip_sec");
        let db_path = tmp.path().join("bench.db");
        let conn = db::init_db(&format!("sqlite:{}?mode=rwc", db_path.display()))
            .await
            .expect("init temp db");

        let now = chrono::Utc::now().timestamp();
        let novel_id = "n_strip_sec";
        novels::ActiveModel {
            id: Set(novel_id.into()),
            user_id: Set("u_bench".into()),
            folder_id: Set(None),
            title: Set("Strip Section Test".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("strip.epub".into()),
            storage_path: Set("strip.epub".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(Some("Japanese".into())),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert novel");

        // Ch 0: bootstrap_qa IR chapter with micro-markup in chapter_sections
        let src0 = "「<ruby>超電磁砲<rt>レールガン</rt></ruby>」と<em>重点</em>とA &amp; B。";
        let tr0 = "「<ruby>超电磁炮<rt>レールガン</rt></ruby>」与<em>重点</em>以及甲与乙。";
        let src1 = "次の行はA &amp; Bの<em>重点</em>確認。";
        let tr1 = "下一行是A &amp; B的<em>重点</em>确认。";

        let doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: src0.into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: src1.into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        let plain = doc.to_plain_text();
        let offsets = doc.block_plain_offsets();

        chapters::ActiveModel {
            id: Set("ch_ir_bqa".into()),
            novel_id: Set(novel_id.into()),
            chapter_idx: Set(0),
            title: Set(Some("第一章".into())),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(plain.clone()),
            normalized_text: Set(plain.clone()),
            source_doc_json: Set(serde_json::to_string(&doc).expect("serialize doc")),
            source_text_scalar_count: Set(plain.chars().count() as i64),
            summary: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert IR chapter");

        chapter_translations::ActiveModel {
            chapter_id: Set("ch_ir_bqa".into()),
            pipeline_name: Set("bootstrap_qa".into()),
            translation_text: Set(format!(
                "{}\n\n{}",
                strip_micro_markup(tr0),
                strip_micro_markup(tr1)
            )),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::TRANSLATED.into()),
            translated_title: Set(Some("第一章".into())),
            updated_at: Set(0),
        }
        .insert(&conn)
        .await
        .expect("insert translation");

        for (sid, bidx, src, tr) in [("sec_ir_0", 0u32, src0, tr0), ("sec_ir_1", 1u32, src1, tr1)] {
            let (start, end, _) = offsets.get(&bidx).expect("block offset");
            chapter_sections::ActiveModel {
                id: Set(sid.into()),
                chapter_id: Set("ch_ir_bqa".into()),
                novel_id: Set(novel_id.into()),
                section_idx: Set(i64::from(bidx)),
                source_text_scalar_start: Set(*start as i64),
                source_text_scalar_end: Set(*end as i64),
                source_text: Set(src.into()),
                source_text_scalar_count: Set((end - start) as i64),
                status: Set("active".into()),
                translation_text: Set(tr.into()),
                translation_status: Set(chapter_section_status::TRANSLATED.into()),
                created_at: Set(now),
            }
            .insert(&conn)
            .await
            .expect("insert IR section");
        }

        // Ch 1: legacy chapter (source_doc_json == "") must NOT strip section texts
        let legacy_src = "<em>原文</em> A &amp; B";
        let legacy_tr = "<ruby>译文<rt>レールガン</rt></ruby> A &amp; B";
        chapters::ActiveModel {
            id: Set("ch_legacy".into()),
            novel_id: Set(novel_id.into()),
            chapter_idx: Set(1),
            title: Set(Some("旧章".into())),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(legacy_src.into()),
            normalized_text: Set(legacy_src.into()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(legacy_src.chars().count() as i64),
            summary: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert legacy chapter");

        chapter_translations::ActiveModel {
            chapter_id: Set("ch_legacy".into()),
            pipeline_name: Set("bootstrap_qa".into()),
            translation_text: Set(legacy_tr.into()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::TRANSLATED.into()),
            translated_title: Set(None),
            updated_at: Set(0),
        }
        .insert(&conn)
        .await
        .expect("insert translation");

        chapter_sections::ActiveModel {
            id: Set("sec_legacy_0".into()),
            chapter_id: Set("ch_legacy".into()),
            novel_id: Set(novel_id.into()),
            section_idx: Set(0),
            source_text_scalar_start: Set(0),
            source_text_scalar_end: Set(legacy_src.chars().count() as i64),
            source_text: Set(legacy_src.into()),
            source_text_scalar_count: Set(legacy_src.chars().count() as i64),
            status: Set("active".into()),
            translation_text: Set(legacy_tr.into()),
            translation_status: Set(chapter_section_status::TRANSLATED.into()),
            created_at: Set(now),
        }
        .insert(&conn)
        .await
        .expect("insert legacy section");

        let mut case = dummy_case("strip-sec");
        case.golden_terms = vec![
            case::GoldenTerm {
                source: "超電磁砲".into(),
                acceptable_targets: vec!["超电磁炮".into()],
                note: String::new(),
            },
            case::GoldenTerm {
                source: "A & B".into(),
                acceptable_targets: vec!["甲与乙".into()],
                note: String::new(),
            },
        ];
        let judge_cfg = JudgeConfig::default();

        let report_ir = build_report(
            &conn,
            novel_id,
            &case,
            "bqa-ir",
            "bootstrap_qa",
            "live",
            "mock",
            1.0,
            Some(&[0]),
            &[],
            None,
            None,
            None,
            None,
            &judge_cfg,
        )
        .await
        .expect("build_report succeeds for IR chapter with sections");

        assert_eq!(
            report_ir.metrics.kana_leak_hits, 0,
            "ruby <rt> must not trigger false-positive kana_leaks"
        );
        assert_eq!(report_ir.metrics.glossary_source_leak_hits, 1);
        assert_eq!(report_ir.metrics.glossary_target_miss_hits, 1);
        assert!(report_ir.metrics.total_source_chars > 0);
        assert_eq!(report_ir.metrics.missing_source_chars, 0);

        // Verify DB glossary_entries NEVER affect hard_score when case.golden_terms is empty
        let case_no_golden = dummy_case("strip-sec-no-golden");
        let report_no_golden = build_report(
            &conn,
            novel_id,
            &case_no_golden,
            "bqa-ir-no-golden",
            "bootstrap_qa",
            "live",
            "mock",
            1.0,
            Some(&[0]),
            &[],
            None,
            None,
            None,
            None,
            &judge_cfg,
        )
        .await
        .expect("build_report succeeds with empty golden_terms");
        assert_eq!(report_no_golden.metrics.glossary_source_leak_hits, 0);
        assert_eq!(report_no_golden.metrics.glossary_target_miss_hits, 0);
        assert!(
            (report_no_golden.metrics.hard_score - 100.0).abs() < 1e-9,
            "DB glossary_entries must not penalize hard_score, got {}",
            report_no_golden.metrics.hard_score
        );

        let ch_ir = &report_ir.chapters[0];
        assert_eq!(ch_ir.sections.len(), 2);
        assert_eq!(ch_ir.sections[0].source_text, "「超電磁砲」と重点とA & B。");
        assert_eq!(ch_ir.sections[0].translation_text, "「超电磁炮」与重点以及甲与乙。");
        assert!(ch_ir.sections[0].diagnostics.kana_leaks.is_empty());
        assert!(ch_ir.sections[0].diagnostics.glossary_source_leaks.is_empty());
        assert!(ch_ir.sections[0].diagnostics.glossary_target_misses.is_empty());

        assert_eq!(ch_ir.sections[1].source_text, "次の行はA & Bの重点確認。");
        assert_eq!(ch_ir.sections[1].translation_text, "下一行是A & B的重点确认。");
        assert!(ch_ir.sections[1].diagnostics.kana_leaks.is_empty());
        assert_eq!(
            ch_ir.sections[1].diagnostics.glossary_source_leaks,
            vec!["A & B → 甲与乙"]
        );
        assert_eq!(
            ch_ir.sections[1].diagnostics.glossary_target_misses,
            vec!["A & B (期望: 甲与乙)"]
        );

        assert_eq!(ch_ir.aligned_units.len(), 2);
        assert_eq!(ch_ir.aligned_units[0].unit.source_text, "「超電磁砲」と重点とA & B。");
        assert_eq!(
            ch_ir.aligned_units[0].unit.translation_text,
            "「超电磁炮」与重点以及甲与乙。"
        );
        assert_eq!(ch_ir.aligned_units[1].unit.source_text, "次の行はA & Bの重点確認。");
        assert_eq!(
            ch_ir.aligned_units[1].unit.translation_text,
            "下一行是A & B的重点确认。"
        );

        // Verify legacy chapter (source_doc_json == "") remains completely unchanged
        let report_legacy = build_report(
            &conn,
            novel_id,
            &case,
            "legacy",
            "bootstrap_qa",
            "live",
            "mock",
            1.0,
            Some(&[1]),
            &[],
            None,
            None,
            None,
            None,
            &judge_cfg,
        )
        .await
        .expect("build_report succeeds for legacy chapter");

        let ch_leg = &report_legacy.chapters[0];
        assert_eq!(ch_leg.sections[0].source_text, legacy_src);
        assert_eq!(ch_leg.sections[0].translation_text, legacy_tr);
        assert_eq!(ch_leg.aligned_units[0].unit.source_text, legacy_src);
        assert_eq!(ch_leg.aligned_units[0].unit.translation_text, legacy_tr);

        drop(conn);
    }

    #[tokio::test]
    async fn build_report_accumulates_new_hard_rules_and_ignores_db_glossary_for_scoring() {
        let tmp = TempDir::new("elab_bench_new_hard_rules");
        let db_path = tmp.path().join("bench.db");
        let conn = db::init_db(&format!("sqlite:{}?mode=rwc", db_path.display()))
            .await
            .expect("init temp db");

        let now = chrono::Utc::now().timestamp();
        let novel_id = "n_hard_rules";
        novels::ActiveModel {
            id: Set(novel_id.into()),
            user_id: Set("u_bench".into()),
            folder_id: Set(None),
            title: Set("Hard Rules Test".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("hr.epub".into()),
            storage_path: Set("hr.epub".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(Some("Japanese".into())),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert novel");

        let sec0_src = "オルカで秘密の言葉を聞いた。";
        let sec0_tr = "「在ORCA听到了秘语」（未闭合括号。";
        let sec1_src = "小佐内さんは放課後に喫茶店でマカロンをゆっくり食べた。";
        let sec1_tr = "小佐内さんは放課後に喫茶店でマカロンをゆっくり食べた。";
        let sec2_src = "彼女は静かに頷いて窓の外を見つめた。";
        let sec2_tr = "她静静点头看着窗外。她静静点头看着窗外。她静静点头看着窗外。她静静点头看着窗外。";
        let sec3_src = "失敗した段落の二十文字テスト本文だよ。"; // 20 chars

        let full_src = format!("{sec0_src}\n{sec1_src}\n{sec2_src}\n{sec3_src}");
        chapters::ActiveModel {
            id: Set("ch_hr_0".into()),
            novel_id: Set(novel_id.into()),
            chapter_idx: Set(0),
            title: Set(Some("第一章".into())),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(full_src.clone()),
            normalized_text: Set(full_src.clone()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(full_src.chars().count() as i64),
            summary: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert ch");

        chapter_translations::ActiveModel {
            chapter_id: Set("ch_hr_0".into()),
            pipeline_name: Set("bootstrap_qa".into()),
            translation_text: Set(format!("{sec0_tr}\n{sec1_tr}\n{sec2_tr}")),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::TRANSLATED.into()),
            translated_title: Set(None),
            updated_at: Set(0),
        }
        .insert(&conn)
        .await
        .expect("insert translation");

        let rows = [
            ("sec_hr_0", 0i64, sec0_src, sec0_tr, chapter_section_status::TRANSLATED),
            ("sec_hr_1", 1i64, sec1_src, sec1_tr, chapter_section_status::TRANSLATED),
            ("sec_hr_2", 2i64, sec2_src, sec2_tr, chapter_section_status::TRANSLATED),
            ("sec_hr_3", 3i64, sec3_src, "", chapter_section_status::FAILED),
        ];
        let mut cursor = 0i64;
        for (sid, sidx, src, tr, status) in rows {
            let len = src.chars().count() as i64;
            chapter_sections::ActiveModel {
                id: Set(sid.into()),
                chapter_id: Set("ch_hr_0".into()),
                novel_id: Set(novel_id.into()),
                section_idx: Set(sidx),
                source_text_scalar_start: Set(cursor),
                source_text_scalar_end: Set(cursor + len),
                source_text: Set(src.into()),
                source_text_scalar_count: Set(len),
                status: Set("active".into()),
                translation_text: Set(tr.into()),
                translation_status: Set(status.into()),
                created_at: Set(now),
            }
            .insert(&conn)
            .await
            .expect("insert section");
            cursor += len + 1;
        }

        let mut case = dummy_case("hard-rules");
        case.golden_terms = vec![case::GoldenTerm {
            source: "オルカ".into(),
            acceptable_targets: vec!["ORCA".into(), "Orca".into()],
            note: String::new(),
        }];
        let judge_cfg = JudgeConfig::default();

        let report = build_report(
            &conn,
            novel_id,
            &case,
            "hr-tag",
            "bootstrap_qa",
            "live",
            "mock",
            1.0,
            Some(&[0]),
            &[],
            None,
            None,
            None,
            None,
            &judge_cfg,
        )
        .await
        .expect("build_report succeeds");

        let expected_total_chars = sec0_src.chars().count()
            + sec1_src.chars().count()
            + sec2_src.chars().count()
            + sec3_src.chars().count();
        assert_eq!(report.metrics.total_source_chars, expected_total_chars);
        assert_eq!(report.metrics.missing_source_chars, sec3_src.chars().count());
        assert_eq!(report.metrics.unbalanced_punct_hits, 1);
        assert_eq!(report.metrics.copy_suspect_sections, 1);
        assert_eq!(report.metrics.repeat_suspect_sections, 1);
        assert_eq!(
            report.metrics.glossary_target_miss_hits, 0,
            "DB glossary_entries must not trigger glossary_target_miss_hits"
        );
        assert_eq!(
            report.metrics.glossary_source_leak_hits, 0,
            "DB glossary_entries must not trigger glossary_source_leak_hits"
        );
        assert!(report.metrics.hard_score < 100.0);

        drop(conn);
    }

    #[tokio::test]
    async fn concurrent_judge_uses_cache_with_zero_llm_calls_and_deterministic_ordering() {
        use common::config::{LlmProviderConfig, ProviderKind};
        use judge::{
            JudgeCache, MqmDimension, MqmError, MqmSeverity, PairwiseUnitOutcome, PairwiseWinner,
            UnitJudgeResult, compute_unit_cache_key,
        };

        let tmp = TempDir::new("elab_bench_judge_cache_concurrent");
        let cache_path = tmp.path().join(".judge_cache.json");

        // Unreachable local client — if any LLM call is attempted, it fails immediately
        let dummy_pcfg = LlmProviderConfig {
            kind: ProviderKind::OpenaiChat,
            api_key: String::new(),
            base_url: "http://127.0.0.1:1".into(),
            chat_path: "/chat/completions".into(),
            headers: HashMap::new(),
            timeout_seconds: 1,
            stream: false,
            default_model: "dummy-judge".into(),
            default_temperature: 0.0,
            models: HashMap::new(),
            rate_limit_per_min: None,
            max_concurrency: None,
        };
        let client = Arc::new(LlmClient::with_provider(dummy_pcfg, "dummy-judge"));
        let engine = Arc::new(JudgeEngine::new(
            client,
            "dummy_provider".into(),
            "dummy-judge".into(),
            judge::DEFAULT_JUDGE_VERSION.into(),
            0.0,
        ));

        let golden_terms = vec![case::GoldenTerm {
            source: "オルカ".into(),
            acceptable_targets: vec!["ORCA".into()],
            note: String::new(),
        }];

        let units = vec![
            (
                0usize,
                0usize,
                align::AlignedUnit {
                    unit_idx: 0,
                    label: "Ch0-U0".into(),
                    chapter_idx: 0,
                    source_text: "原文0".into(),
                    reference_text: Some("参照0".into()),
                    translation_text: "译文0".into(),
                    baseline_text: Some("基线0".into()),
                    align_mode: "subsection".into(),
                },
            ),
            (
                0usize,
                1usize,
                align::AlignedUnit {
                    unit_idx: 1,
                    label: "Ch0-U1".into(),
                    chapter_idx: 0,
                    source_text: "原文1".into(),
                    reference_text: Some("参照1".into()),
                    translation_text: "译文1".into(),
                    baseline_text: Some("基线1".into()),
                    align_mode: "subsection".into(),
                },
            ),
            (
                1usize,
                0usize,
                align::AlignedUnit {
                    unit_idx: 0,
                    label: "Ch1-U0".into(),
                    chapter_idx: 1,
                    source_text: "原文2".into(),
                    reference_text: Some("参照2".into()),
                    translation_text: "译文2".into(),
                    baseline_text: Some("基线2".into()),
                    align_mode: "subsection".into(),
                },
            ),
            (
                1usize,
                1usize,
                align::AlignedUnit {
                    unit_idx: 1,
                    label: "Ch1-U1".into(),
                    chapter_idx: 1,
                    source_text: "原文3".into(),
                    reference_text: Some("参照3".into()),
                    translation_text: "译文3".into(),
                    baseline_text: Some("基线3".into()),
                    align_mode: "subsection".into(),
                },
            ),
        ];

        let mut cache = JudgeCache::load(&cache_path);
        for (idx, (_, _, u)) in units.iter().enumerate() {
            let key = compute_unit_cache_key(
                engine.judge_version(),
                engine.provider(),
                engine.model(),
                engine.temperature(),
                "Japanese",
                u,
                &golden_terms,
                true,
                true,
            );
            let res = UnitJudgeResult {
                source_chars: 1000,
                mqm_score: 99.0 - (idx as f64) * 5.0,
                penalty_total: 1.0 + (idx as f64) * 5.0,
                errors: vec![MqmError {
                    dimension: MqmDimension::Style,
                    severity: if idx % 2 == 0 {
                        MqmSeverity::Minor
                    } else {
                        MqmSeverity::Major
                    },
                    source_quote: format!("s{idx}"),
                    candidate_quote: format!("c{idx}"),
                    reason: format!("r{idx}"),
                    suggestion: format!("g{idx}"),
                }],
                brief_comment: format!("cached-{idx}"),
                pairwise: Some(PairwiseUnitOutcome {
                    winner: PairwiseWinner::Candidate,
                    forward_pick: "A".into(),
                    reverse_pick: "B".into(),
                    rationale: format!("base-win-{idx}"),
                }),
                pairwise_vs_ref: Some(PairwiseUnitOutcome {
                    winner: if idx == 0 {
                        PairwiseWinner::Candidate
                    } else {
                        PairwiseWinner::Tie
                    },
                    forward_pick: "A".into(),
                    reverse_pick: "tie".into(),
                    rationale: format!("ref-{idx}"),
                }),
            };
            cache
                .insert_and_save(key, res)
                .expect("pre-populate judge cache");
        }

        let shared_cache = Arc::new(tokio::sync::Mutex::new(JudgeCache::load(&cache_path)));
        let results = evaluate_judge_units_concurrently(
            Arc::clone(&engine),
            Some(Arc::clone(&shared_cache)),
            units,
            "Japanese".into(),
            golden_terms,
            3,
            true,
            true,
        )
        .await;

        assert_eq!(results.len(), 4, "all 4 cached units must succeed with 0 LLM calls");
        let coords: Vec<(usize, usize)> = results.iter().map(|(c, u, _)| (*c, *u)).collect();
        assert_eq!(coords, vec![(0, 0), (0, 1), (1, 0), (1, 1)]);
        let comments: Vec<&str> = results
            .iter()
            .map(|(_, _, r)| r.brief_comment.as_str())
            .collect();
        assert_eq!(
            comments,
            vec!["cached-0", "cached-1", "cached-2", "cached-3"]
        );

        let ordered_results: Vec<UnitJudgeResult> =
            results.into_iter().map(|(_, _, r)| r).collect();
        let summary = engine.aggregate(&ordered_results, Some("prev-run"));
        assert_eq!(summary.evaluated_units, 4);
        assert_eq!(summary.total_source_chars, 4000);
        // 2 Minor (2.0) + 2 Major (10.0) = 12.0 over 4000 chars => penalty_per_1k = 3.0
        assert!((summary.penalty_per_1k - 3.0).abs() < 1e-9);
        assert_eq!(summary.critical_count, 0);
        assert_eq!(summary.major_count, 2);
        assert_eq!(summary.minor_count, 2);
        assert_eq!(summary.pairwise.as_ref().expect("pw base").wins, 4);
        let pw_ref = summary.pairwise_vs_ref.as_ref().expect("pw ref");
        assert_eq!(pw_ref.wins, 1);
        assert_eq!(pw_ref.ties, 3);
        assert_eq!(pw_ref.losses, 0);
    }

    #[test]
    fn cli_batch_summary_formats_pen_per_1k_cmm_and_pairwise_rates() {
        use judge::{DimensionScores, PairwiseSummary};

        let row = LeaderboardRow {
            profile: "profiles/demo.toml".into(),
            case_name: "shoshimin".into(),
            pipeline: "bootstrap_qa".into(),
            tag: "v2".into(),
            model: "mock/model".into(),
            elapsed_secs: 12.3,
            hard_score: 97.5,
            metrics: RunMetrics {
                total_sections: 10,
                translated_sections: 10,
                failed_sections: 0,
                hard_score: 97.5,
                ..Default::default()
            },
            judge: Some(JudgeSummary {
                judge_version: judge::DEFAULT_JUDGE_VERSION.into(),
                judge_provider: "p".into(),
                judge_model: "m".into(),
                evaluated_units: 6,
                total_source_chars: 6000,
                mqm_total: 92.4,
                penalty_per_1k: 7.6,
                by_dimension: DimensionScores {
                    accuracy: 98.0,
                    voice: 96.0,
                    style: 95.0,
                    terminology: 99.0,
                    format: 100.0,
                },
                critical_count: 0,
                major_count: 4,
                minor_count: 11,
                pairwise: Some(PairwiseSummary {
                    baseline_tag: "base".into(),
                    total_units: 6,
                    wins: 4,
                    ties: 2,
                    losses: 0,
                    effective_win_rate: 83.3,
                }),
                pairwise_vs_ref: Some(PairwiseSummary {
                    baseline_tag: "reference".into(),
                    total_units: 6,
                    wins: 2,
                    ties: 2,
                    losses: 2,
                    effective_win_rate: 50.0,
                }),
            }),
            report_rel_path: "run/report.html".into(),
        };

        let line = format_batch_summary_row("profiles/demo.toml", &row, Path::new("/tmp/report.html"));
        assert!(line.contains("MQM=92.4 (Pen/1k=7.6 C/M/m=0/4/11 A:98/V:96/S:95/T:99/F:100)"));
        assert!(line.contains("Hard=97.5"));
        assert!(line.contains("| vsBase=83%"));
        assert!(line.contains("| vsRef=50%"));

        let mut no_pw_row = row.clone();
        if let Some(j) = no_pw_row.judge.as_mut() {
            j.pairwise = None;
            j.pairwise_vs_ref = None;
        }
        let no_pw_line = format_batch_summary_row("profiles/demo.toml", &no_pw_row, Path::new("/tmp/report.html"));
        assert!(!no_pw_line.contains("vsBase="));
        assert!(!no_pw_line.contains("vsRef="));
    }

    #[tokio::test]
    async fn build_report_wires_judge_cache_skips_empty_units_and_respects_max_units() {
        use common::config::{LlmProviderConfig, ProviderKind};
        use judge::{MqmDimension, MqmError, MqmSeverity, UnitJudgeResult};

        let tmp = TempDir::new("elab_bench_build_report_judge_cache");
        let db_path = tmp.path().join("bench.db");
        let conn = db::init_db(&format!("sqlite:{}?mode=rwc", db_path.display()))
            .await
            .expect("init temp db");

        let now = chrono::Utc::now().timestamp();
        let novel_id = "n_judge_e2e";
        novels::ActiveModel {
            id: Set(novel_id.into()),
            user_id: Set("u_bench".into()),
            folder_id: Set(None),
            title: Set("Judge E2E".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("j.epub".into()),
            storage_path: Set("j.epub".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(Some("Japanese".into())),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        }
        .insert(&conn)
        .await
        .expect("insert novel");

        // Chapter 0 has 3 sections: sec0 translated, sec1 empty (skipped), sec2 translated
        // Chapter 1 has 1 translated section (excluded by max_units = 2)
        for (cid, cidx, title, full_src, full_tr) in [
            ("ch_j0", 0i64, "第一章", "第一段\n第二段\n第三段", "译文一\n\n译文三"),
            ("ch_j1", 1i64, "第二章", "第四段", "译文四"),
        ] {
            chapters::ActiveModel {
                id: Set(cid.into()),
                novel_id: Set(novel_id.into()),
                chapter_idx: Set(cidx),
                title: Set(Some(title.into())),
                chapter_kind: Set(chapter_kind::STORY.into()),
                source_text: Set(full_src.into()),
                normalized_text: Set(full_src.into()),
                source_doc_json: Set(String::new()),
                source_text_scalar_count: Set(full_src.chars().count() as i64),
                summary: Set(None),
            }
            .insert(&conn)
            .await
            .expect("insert ch");

            chapter_translations::ActiveModel {
                chapter_id: Set(cid.into()),
                pipeline_name: Set("bootstrap_qa".into()),
                translation_text: Set(full_tr.into()),
                translation_doc_json: Set(String::new()),
                translation_status: Set(chapter_status::TRANSLATED.into()),
                translated_title: Set(None),
                updated_at: Set(0),
            }
            .insert(&conn)
            .await
            .expect("insert translation");
        }

        for (sid, cid, sidx, src, tr, status) in [
            ("s_j0_0", "ch_j0", 0i64, "第一段", "译文一", chapter_section_status::TRANSLATED),
            ("s_j0_1", "ch_j0", 1i64, "第二段", "   ", chapter_section_status::FAILED),
            ("s_j0_2", "ch_j0", 2i64, "第三段", "译文三", chapter_section_status::TRANSLATED),
            ("s_j1_0", "ch_j1", 0i64, "第四段", "译文四", chapter_section_status::TRANSLATED),
        ] {
            let len = src.chars().count() as i64;
            chapter_sections::ActiveModel {
                id: Set(sid.into()),
                chapter_id: Set(cid.into()),
                novel_id: Set(novel_id.into()),
                section_idx: Set(sidx),
                source_text_scalar_start: Set(0),
                source_text_scalar_end: Set(len),
                source_text: Set(src.into()),
                source_text_scalar_count: Set(len),
                status: Set("active".into()),
                translation_text: Set(tr.into()),
                translation_status: Set(status.into()),
                created_at: Set(now),
            }
            .insert(&conn)
            .await
            .expect("insert sec");
        }

        let dummy_pcfg = LlmProviderConfig {
            kind: ProviderKind::OpenaiChat,
            api_key: String::new(),
            base_url: "http://127.0.0.1:1".into(),
            chat_path: "/chat/completions".into(),
            headers: HashMap::new(),
            timeout_seconds: 1,
            stream: false,
            default_model: "dummy-judge".into(),
            default_temperature: 0.0,
            models: HashMap::new(),
            rate_limit_per_min: None,
            max_concurrency: None,
        };
        let client = Arc::new(LlmClient::with_provider(dummy_pcfg, "dummy-judge"));
        let engine = Arc::new(JudgeEngine::new(
            client,
            "dummy_provider".into(),
            "dummy-judge".into(),
            judge::DEFAULT_JUDGE_VERSION.into(),
            0.0,
        ));

        let case = dummy_case("judge-e2e");
        let cache_path = tmp.path().join(".judge_cache.json");
        let mut cache = JudgeCache::load(&cache_path);

        // Pre-populate cache for the 2 eligible units (ch0 sec0 and ch0 sec2)
        for (unit_idx, label, src, tr, comment) in [
            (0usize, "Section #0", "第一段", "译文一", "hit-sec0"),
            (2usize, "Section #2", "第三段", "译文三", "hit-sec2"),
        ] {
            let unit = AlignedUnit {
                unit_idx,
                label: label.into(),
                chapter_idx: 0,
                source_text: src.into(),
                reference_text: None,
                translation_text: tr.into(),
                baseline_text: None,
                align_mode: "section".into(),
            };
            let key = compute_unit_cache_key(
                engine.judge_version(),
                engine.provider(),
                engine.model(),
                engine.temperature(),
                &case.source_language,
                &unit,
                &case.golden_terms,
                false,
                false,
            );
            cache
                .insert_and_save(
                    key,
                    UnitJudgeResult {
                        source_chars: 1000,
                        mqm_score: 99.0,
                        penalty_total: 1.0,
                        errors: vec![MqmError {
                            dimension: MqmDimension::Style,
                            severity: MqmSeverity::Minor,
                            source_quote: src.into(),
                            candidate_quote: tr.into(),
                            reason: "minor".into(),
                            suggestion: String::new(),
                        }],
                        brief_comment: comment.into(),
                        pairwise: None,
                        pairwise_vs_ref: None,
                    },
                )
                .expect("populate cache");
        }

        let shared_cache = Arc::new(Mutex::new(JudgeCache::load(&cache_path)));
        let judge_cfg = JudgeConfig {
            enabled: true,
            max_units: 2,
            concurrency: 2,
            cache_enabled: true,
            ..Default::default()
        };

        let report = build_report(
            &conn,
            novel_id,
            &case,
            "judge-e2e-tag",
            "bootstrap_qa",
            "live",
            "mock",
            1.0,
            None,
            &[],
            None,
            None,
            Some(Arc::clone(&engine)),
            Some(shared_cache),
            &judge_cfg,
        )
        .await
        .expect("build_report succeeds with cached judge");

        assert_eq!(report.chapters.len(), 2);
        assert_eq!(
            report.chapters[0].aligned_units[0]
                .judge
                .as_ref()
                .expect("sec0 judged")
                .brief_comment,
            "hit-sec0"
        );
        assert!(
            report.chapters[0].aligned_units[1].judge.is_none(),
            "empty translation unit must be skipped"
        );
        assert_eq!(
            report.chapters[0].aligned_units[2]
                .judge
                .as_ref()
                .expect("sec2 judged")
                .brief_comment,
            "hit-sec2"
        );
        assert!(
            report.chapters[1].aligned_units[0].judge.is_none(),
            "ch1 sec0 must not be judged because max_units=2 cap was reached"
        );

        let summary = report.judge.as_ref().expect("judge summary present");
        assert_eq!(summary.evaluated_units, 2);
        assert_eq!(summary.minor_count, 2);
        assert!((summary.penalty_per_1k - 1.0).abs() < 1e-9);

        drop(conn);
    }
}
