mod align;
mod case;
mod config;
mod judge;
mod metrics;
mod report;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use common::config::LlmConfig;
use common::constants::{chapter_section_status, chapter_status};
use common::db;
use common::entities::{chapter_sections, chapters, glossary_entries, novels};
use common::parser;
use common::splitter::{slice_by_scalar_range, split_by_sentences};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QueryOrder,
};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;
use translate::llm_client::LlmClient;
use translate::pipeline::{
    PipelineRunContext, PipelineRunOptions, build_pipeline, default_registry,
};
use uuid::Uuid;

use align::{RawSectionSlice, align_chapter};
use case::{BenchCase, bench_root, load_all_cases, load_case};
use config::{
    BenchMode, JudgeConfig, MasterConfig, ProfileConfig, resolve_llm_config_path, resolve_path,
};
use judge::{JudgeEngine, JudgeSummary};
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
        "Judge enabled        : {} (version={}, max_units={}, pairwise={})",
        master.judge.enabled,
        master.judge.judge_version,
        master.judge.max_units,
        master.judge.pairwise_enabled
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

    let judge_engine = build_judge_engine(&root, &master)?;
    let batch_ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();

    let mut results = Vec::with_capacity(master.profiles.len());
    for (idx, profile_ref) in master.profiles.iter().enumerate() {
        println!(
            "────────────────────────────────────────────────────────────\n[{}/{}] Running profile: {}",
            idx + 1,
            master.profiles.len(),
            profile_ref
        );
        match run_profile(&root, &master, judge_engine.as_ref(), profile_ref).await {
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
        Some(write_leaderboard_artifacts(&root.join("runs"), &batch_ts, &ok_rows)?)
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
            let mqm_str = row
                .judge
                .as_ref()
                .map(|j| {
                    format!(
                        "MQM={:.1} (A:{:.0}/V:{:.0}/S:{:.0}/T:{:.0}/F:{:.0})",
                        j.mqm_total,
                        j.by_dimension.accuracy,
                        j.by_dimension.voice,
                        j.by_dimension.style,
                        j.by_dimension.terminology,
                        j.by_dimension.format
                    )
                })
                .unwrap_or_else(|| "MQM=off".to_string());
            println!(
                "  [OK]   {} ({} | {} [{}]) | {} | Hard={:.1} | sec={}/{} fail={}\n         Report: {}",
                r.profile_path,
                row.case_name,
                row.pipeline,
                row.tag,
                mqm_str,
                row.hard_score,
                row.metrics.translated_sections,
                row.metrics.total_sections,
                row.metrics.failed_sections,
                rp.display()
            );
        }
    }
    if let Some(lb) = lb_path {
        println!("  Leaderboard : {}", lb.display());
        println!("  Latest      : {}", root.join("runs/latest-leaderboard.html").display());
    }
    println!("════════════════════════════════════════════════════════════");

    if failed > 0 {
        bail!("{failed} profile(s) failed");
    }
    Ok(())
}

fn build_judge_engine(root: &Path, master: &MasterConfig) -> Result<Option<JudgeEngine>> {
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
    Ok(Some(JudgeEngine::new(
        client,
        pname,
        model_id,
        master.judge.judge_version.clone(),
        master.judge.temperature,
    )))
}

async fn run_profile(
    root: &Path,
    master: &MasterConfig,
    judge_engine: Option<&JudgeEngine>,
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
            let conn = db::init_db(&format!("sqlite:{}?mode=ro", abs.display())).await?;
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
            let cfg = Arc::new(llm_cfg.to_translation_config(&pname, &pipeline_name)?);
            let llm = Arc::new(LlmClient::with_provider(pcfg, &model_id));
            let model_label = format!("{pname}/{model_id}");
            println!("  Model    : {} (from {})", model_label, llm_path.display());

            let (conn, novel_id) = if let Some(ref reuse_raw) = profile.reuse_db {
                let reuse_src = resolve_path(root, reuse_raw);
                let target_db = out_dir.join("bench.db");
                std::fs::copy(&reuse_src, &target_db).with_context(|| {
                    format!("failed to copy reuse_db: {}", reuse_src.display())
                })?;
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
                let novel_id = import_epub(
                    &conn,
                    &src_path,
                    cfg.section_split_target_scalar_count as usize,
                )
                .await?;
                (conn, novel_id)
            };

            let selected = if profile.chapters.is_empty() {
                case.default_chapters.clone()
            } else {
                profile.chapters.clone()
            };

            if profile.reset_target_chapters && profile.mode == BenchMode::Live {
                let all_ch = chapters::Entity::find()
                    .filter(chapters::Column::NovelId.eq(&novel_id))
                    .order_by_asc(chapters::Column::ChapterIdx)
                    .all(&conn)
                    .await?;
                for ch in all_ch {
                    let idx = ch.chapter_idx as usize;
                    if selected.is_empty() || selected.contains(&idx) {
                        reset_chapter_translations(&conn, &ch.id).await?;
                    }
                }
            }

            let target_chapters = if selected.is_empty() {
                None
            } else {
                Some(selected.clone())
            };

            let ctx = PipelineRunContext {
                db: conn.clone(),
                config: Arc::clone(&cfg),
                llm_client: Arc::clone(&llm),
                novel_id: novel_id.clone(),
                job_id: format!("bench_{}_{}", pipeline.name(), ts),
                options: PipelineRunOptions {
                    retry_failed: true,
                    target_chapters: target_chapters.clone(),
                    bootstrap_only: profile.mode == BenchMode::BootstrapOnly,
                    params: profile.pipeline_params_json(),
                },
                cancel: CancellationToken::new(),
            };

            pipeline.run(&ctx).await?;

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

async fn reset_chapter_translations(db: &DatabaseConnection, chapter_id: &str) -> Result<()> {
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

    chapters::Entity::update_many()
        .col_expr(
            chapters::Column::TranslationStatus,
            Expr::value(chapter_status::NO_TRANSLATE),
        )
        .col_expr(chapters::Column::TranslationText, Expr::value(String::new()))
        .filter(chapters::Column::Id.eq(chapter_id))
        .exec(db)
        .await?;
    Ok(())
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
        .skip(case.reference_chapter_offset)
        .map(|c| (c.title, c.source_text))
        .collect())
}

fn load_baseline_map(
    compare_dir: Option<&Path>,
) -> Result<Option<(String, HashMap<(i64, i64), String>)>> {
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

async fn import_epub(
    db: &DatabaseConnection,
    epub_path: &Path,
    target_scalar_count: usize,
) -> Result<String> {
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
        source_language: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        series_id: Set(None),
    }
    .insert(db)
    .await?;

    for (idx, ch) in parsed.chapters.into_iter().enumerate() {
        let ch_id = format!("ch_bench_{}", Uuid::now_v7());
        let scalar_count = ch.source_text.chars().count() as i64;
        chapters::ActiveModel {
            id: Set(ch_id.clone()),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(idx as i64),
            title: Set(ch.title),
            source_text: Set(ch.source_text.clone()),
            normalized_text: Set(ch.normalized_text),
            source_text_scalar_count: Set(scalar_count),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_status: Set(chapter_status::NO_TRANSLATE.into()),
        }
        .insert(db)
        .await?;

        let split = split_by_sentences(&ch.source_text, target_scalar_count);
        for (s_idx, s) in split.into_iter().enumerate() {
            let sc = s.source_text.chars().count() as i64;
            chapter_sections::ActiveModel {
                id: Set(format!("sec_bench_{}", Uuid::now_v7())),
                chapter_id: Set(ch_id.clone()),
                novel_id: Set(novel_id.clone()),
                section_idx: Set(s_idx as i64),
                source_text_scalar_start: Set(s.source_text_scalar_start as i64),
                source_text_scalar_end: Set(s.source_text_scalar_end as i64),
                source_text: Set(s.source_text),
                source_text_scalar_count: Set(sc),
                status: Set("active".into()),
                translation_text: Set(String::new()),
                translation_status: Set(chapter_section_status::NO_TRANSLATE.into()),
                created_at: Set(now),
            }
            .insert(db)
            .await?;
        }
    }

    Ok(novel_id)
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
    judge_engine: Option<&JudgeEngine>,
    judge_cfg: &JudgeConfig,
) -> Result<BenchRunReport> {
    let novel = novels::Entity::find_by_id(novel_id)
        .one(db)
        .await?
        .context("novel missing when building report")?;

    let gloss_rows = glossary_entries::Entity::find()
        .filter(glossary_entries::Column::ScopeId.eq(novel_id))
        .order_by_asc(glossary_entries::Column::TermType)
        .all(db)
        .await?;
    let glossary: Vec<GlossaryPair> = gloss_rows
        .into_iter()
        .map(|g| GlossaryPair {
            term_type: g.term_type,
            source_term: g.source_term,
            target_term: g.target_term,
            prompt_hint: g.prompt_hint,
        })
        .collect();

    let ch_rows = chapters::Entity::find()
        .filter(chapters::Column::NovelId.eq(novel_id))
        .order_by_asc(chapters::Column::ChapterIdx)
        .all(db)
        .await?;

    let mut chapter_reports = Vec::new();
    let mut metrics = RunMetrics::default();
    let mut ratio_sum = 0.0f64;
    let mut ratio_cnt = 0usize;
    let mut all_unit_judge_results = Vec::new();
    let mut judged_so_far = 0usize;

    for ch in ch_rows {
        let idx = ch.chapter_idx as usize;
        if let Some(allowed) = chapter_filter {
            if !allowed.contains(&idx) {
                continue;
            }
        }
        let sec_rows = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(&ch.id))
            .order_by_asc(chapter_sections::Column::SectionIdx)
            .all(db)
            .await?;

        let ref_pair = ref_chapters.get(idx);
        let ref_full = ref_pair.map(|(_, t)| t.clone());
        let ref_total_chars = ref_full.as_ref().map(|t| t.chars().count()).unwrap_or(0);
        let src_total_chars = ch.source_text_scalar_count.max(1) as usize;

        let raw_slices: Vec<RawSectionSlice> = sec_rows
            .iter()
            .map(|s| RawSectionSlice {
                section_idx: s.section_idx,
                scalar_start: s.source_text_scalar_start.max(0) as usize,
                scalar_end: s.source_text_scalar_end.max(0) as usize,
                source_text: s.source_text.clone(),
                translation_text: s.translation_text.clone(),
                baseline_text: baseline_map
                    .and_then(|m| m.get(&(ch.chapter_idx, s.section_idx)))
                    .cloned(),
            })
            .collect();

        // 1. 精确对齐单元（优先按小节号 1:1 对齐，供裁判与精读使用）
        let aligned = align_chapter(
            ch.chapter_idx,
            &ch.source_text,
            &ch.translation_text,
            ref_full.as_deref(),
            &raw_slices,
        );

        let mut aligned_reports = Vec::with_capacity(aligned.len());
        for unit in aligned {
            let judge_res = if let Some(engine) = judge_engine {
                let under_cap = judge_cfg.max_units == 0 || judged_so_far < judge_cfg.max_units;
                if under_cap && !unit.translation_text.trim().is_empty() {
                    judged_so_far += 1;
                    tracing::info!(
                        chapter = ch.chapter_idx,
                        unit = %unit.label,
                        "bench judge: evaluating aligned unit"
                    );
                    match engine
                        .evaluate_unit(&unit, &glossary, judge_cfg.pairwise_enabled)
                        .await
                    {
                        Ok(res) => {
                            all_unit_judge_results.push(res.clone());
                            Some(res)
                        }
                        Err(e) => {
                            tracing::warn!(unit = %unit.label, error = %e, "judge failed on unit");
                            None
                        }
                    }
                } else {
                    None
                }
            } else {
                None
            };
            aligned_reports.push(AlignedUnitReport {
                unit,
                judge: judge_res,
            });
        }

        // 2. 底层 section 细粒度硬规则诊断（兼顾整章直翻流水线）
        let any_section_translated = sec_rows
            .iter()
            .any(|s| !s.translation_text.trim().is_empty());
        let mut sec_reports = Vec::new();

        if !any_section_translated && !ch.translation_text.trim().is_empty() {
            metrics.total_sections += 1;
            if ch.translation_status == chapter_status::TRANSLATED {
                metrics.translated_sections += 1;
            } else if ch.translation_status == chapter_status::QA_FAILED {
                metrics.failed_sections += 1;
            }
            let diag = analyze_section(&ch.source_text, &ch.translation_text, &glossary);
            accumulate_diag(&mut metrics, &diag, &mut ratio_sum, &mut ratio_cnt);
            let baseline_text = baseline_map
                .and_then(|m| m.get(&(ch.chapter_idx, 0)))
                .cloned();
            sec_reports.push(SectionReport {
                section_idx: 0,
                section_id: format!("chapter:{}", ch.id),
                status: ch.translation_status.clone(),
                source_text: ch.source_text.clone(),
                translation_text: ch.translation_text.clone(),
                reference_slice: ref_full.clone(),
                baseline_text,
                diagnostics: diag,
            });
        } else {
            for s in sec_rows {
                metrics.total_sections += 1;
                if s.translation_status == chapter_section_status::TRANSLATED {
                    metrics.translated_sections += 1;
                } else if s.translation_status == chapter_section_status::FAILED {
                    metrics.failed_sections += 1;
                }

                let diag = analyze_section(&s.source_text, &s.translation_text, &glossary);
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
                    source_text: s.source_text,
                    translation_text: s.translation_text,
                    reference_slice,
                    baseline_text,
                    diagnostics: diag,
                });
            }
        }

        chapter_reports.push(ChapterReport {
            chapter_idx: ch.chapter_idx,
            title: ch.title.unwrap_or_else(|| format!("Chapter {}", ch.chapter_idx)),
            status: ch.translation_status,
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

    let judge_summary: Option<JudgeSummary> = match (judge_engine, all_unit_judge_results.is_empty()) {
        (Some(engine), false) => Some(engine.aggregate(&all_unit_judge_results, compare_tag.as_deref())),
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
