mod case;
mod config;
mod metrics;
mod report;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use common::config::Config;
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

use case::{BenchCase, bench_root, load_all_cases, load_case};
use config::{BenchMode, MasterConfig, ProfileConfig, resolve_path};
use metrics::{GlossaryPair, RunMetrics, analyze_section};
use report::{BenchRunReport, ChapterReport, SectionReport, write_run_artifacts};

struct ProfileSummary {
    profile_path: String,
    case_name: String,
    pipeline: String,
    tag: String,
    report_path: Option<PathBuf>,
    metrics: Option<RunMetrics>,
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
    if master.profiles.is_empty() {
        println!("No profiles enabled in bench.toml (`profiles = []`). Nothing to run.");
        return Ok(());
    }
    println!(
        "Queued profiles ({})  : {:?}\n",
        master.profiles.len(),
        master.profiles
    );

    let mut results = Vec::with_capacity(master.profiles.len());
    for (idx, profile_ref) in master.profiles.iter().enumerate() {
        println!(
            "────────────────────────────────────────────────────────────\n[{}/{}] Running profile: {}",
            idx + 1,
            master.profiles.len(),
            profile_ref
        );
        match run_profile(&root, &master, profile_ref).await {
            Ok((case_name, pipeline, tag, report_path, metrics)) => {
                results.push(ProfileSummary {
                    profile_path: profile_ref.clone(),
                    case_name,
                    pipeline,
                    tag,
                    report_path: Some(report_path),
                    metrics: Some(metrics),
                    error: None,
                });
            }
            Err(e) => {
                eprintln!("Profile `{}` failed: {:#}", profile_ref, e);
                results.push(ProfileSummary {
                    profile_path: profile_ref.clone(),
                    case_name: "-".into(),
                    pipeline: "-".into(),
                    tag: "-".into(),
                    report_path: None,
                    metrics: None,
                    error: Some(format!("{e:#}")),
                });
            }
        }
    }

    println!("\n════════════════════════════════════════════════════════════");
    println!("Bench Batch Summary ({} profiles):", results.len());
    let mut failed = 0usize;
    for r in &results {
        if let Some(err) = &r.error {
            failed += 1;
            println!("  [FAIL] {} -> {}", r.profile_path, err);
        } else if let (Some(m), Some(rp)) = (&r.metrics, &r.report_path) {
            println!(
                "  [OK]   {} ({} | pipeline={} [{}]) | sec={}/{} failed={} | quotes={} kana={} miss={} coll={}\n         Report: {}",
                r.profile_path,
                r.case_name,
                r.pipeline,
                r.tag,
                m.translated_sections,
                m.total_sections,
                m.failed_sections,
                m.unbalanced_quote_sections,
                m.kana_leak_hits,
                m.glossary_target_miss_hits,
                m.colloquial_hint_hits,
                rp.display()
            );
        }
    }
    println!("════════════════════════════════════════════════════════════");

    if failed > 0 {
        bail!("{failed} profile(s) failed");
    }
    Ok(())
}

async fn run_profile(
    root: &Path,
    master: &MasterConfig,
    profile_ref: &str,
) -> Result<(String, String, String, PathBuf, RunMetrics)> {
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
    println!("  Pipeline : {} | Mode: {:?} | Tag: {}", pipeline_name, profile.mode, tag);

    let out_dir = root
        .join("runs")
        .join(format!("{}-{}-{}", case.name, sanitize_tag(&tag), ts));
    std::fs::create_dir_all(&out_dir)?;

    let compare_path = profile
        .compare
        .as_deref()
        .map(|p| resolve_path(root, p));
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
            let effective_backend = profile
                .backend_config
                .as_deref()
                .or(master.backend_config.as_deref());
            let backend_cfg = load_backend_config(root, effective_backend)?;
            let cfg = Arc::new(backend_cfg);
            let model = cfg.active_provider().default_model.clone();
            let llm = Arc::new(LlmClient::with_provider_default_model(cfg.active_provider()));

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
                    model,
                    Some(vec![]),
                )
            } else {
                (
                    conn,
                    novel_id,
                    format!("live(chapters={selected:?})"),
                    model,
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
    )
    .await?;

    write_run_artifacts(&out_dir, &report)?;
    Ok((
        case.name,
        pipeline_name,
        tag,
        out_dir.join("report.html"),
        report.metrics,
    ))
}

fn load_backend_config(root: &Path, custom: Option<&str>) -> Result<Config> {
    if let Some(p) = custom {
        let resolved = resolve_path(root, p);
        return Config::from_path(&resolved)
            .with_context(|| format!("failed to load backend_config: {}", resolved.display()));
    }
    Config::load().context("failed to load backend-config.toml")
}

/// 复用 Bootstrap 种子库重翻时，重置指定章节的译文与状态，便于反复调 Prompt / 换流水线。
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

        // 兼容「整章直翻」类流水线：若各 section 译文全为空但整章 translation_text 非空，则按整章生成 1 条对照项
        let any_section_translated = sec_rows.iter().any(|s| !s.translation_text.trim().is_empty());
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
            sections: sec_reports,
        });
    }

    if ratio_cnt > 0 {
        metrics.avg_length_ratio = ratio_sum / (ratio_cnt as f64);
    }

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
