mod case;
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
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QueryOrder,
};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;
use translate::llm_client::LlmClient;
use translate::premium::bootstrap::BootStrapNode;
use translate::premium::orchestrator::Orchestrator;
use uuid::Uuid;

use case::{BenchCase, bench_root, load_all_cases, load_case};
use metrics::{GlossaryPair, RunMetrics, analyze_section};
use report::{BenchRunReport, ChapterReport, SectionReport, write_run_artifacts};

struct CliArgs {
    list: bool,
    case_name: Option<String>,
    chapters: Option<Vec<usize>>,
    only_bootstrap: bool,
    reuse_db: Option<PathBuf>,
    from_db: Option<PathBuf>,
    compare_dir: Option<PathBuf>,
    tag: Option<String>,
}

fn parse_args() -> Result<CliArgs> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = CliArgs {
        list: false,
        case_name: None,
        chapters: None,
        only_bootstrap: false,
        reuse_db: None,
        from_db: None,
        compare_dir: None,
        tag: None,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--list" | "-l" => {
                out.list = true;
                i += 1;
            }
            "--case" | "-c" => {
                i += 1;
                out.case_name = Some(args.get(i).context("--case requires a name")?.clone());
                i += 1;
            }
            "--chapters" => {
                i += 1;
                let raw = args.get(i).context("--chapters requires comma-separated indices (e.g. 0,1)")?;
                let mut list = Vec::new();
                for part in raw.split(',') {
                    if !part.trim().is_empty() {
                        list.push(part.trim().parse::<usize>()?);
                    }
                }
                out.chapters = Some(list);
                i += 1;
            }
            "--only" => {
                i += 1;
                let stage = args.get(i).context("--only requires a stage (bootstrap)")?;
                if stage != "bootstrap" {
                    bail!("unsupported --only stage: {stage} (supported: bootstrap)");
                }
                out.only_bootstrap = true;
                i += 1;
            }
            "--reuse-db" => {
                i += 1;
                out.reuse_db = Some(PathBuf::from(args.get(i).context("--reuse-db requires a path")?));
                i += 1;
            }
            "--from-db" => {
                i += 1;
                out.from_db = Some(PathBuf::from(args.get(i).context("--from-db requires a path")?));
                i += 1;
            }
            "--compare" => {
                i += 1;
                out.compare_dir = Some(PathBuf::from(args.get(i).context("--compare requires a run dir")?));
                i += 1;
            }
            "--tag" => {
                i += 1;
                out.tag = Some(args.get(i).context("--tag requires a label")?.clone());
                i += 1;
            }
            "--help" | "-h" => {
                print_usage();
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}\nRun with --help for usage."),
        }
    }

    Ok(out)
}

fn print_usage() {
    println!(
        r#"elab translation benchmark runner

USAGE:
  cargo run -p bench -- --list
  cargo run -p bench -- --case <name> [OPTIONS]

OPTIONS:
  --list, -l                  列出 cases/*.toml 中全部可用 benchmark
  --case, -c <name>           选择 benchmark 名称（如 shoshimin / instant-death）
  --chapters <0,1,...>        指定要翻译的章节索引（默认使用 case TOML 配置；传 all 外的数字列表）
  --only bootstrap            仅执行全书预分析（Bootstrap）并导出术语/角色报告
  --reuse-db <path>           复用已有 bench.db（跳过导入与已完成 bootstrap，直接调翻译）
  --from-db <path>            零 Token 模式：直接读取已有 SQLite（如 ../runtime-data/app.db）生成对照报告
  --compare <prev-run-dir>    读取历史评测目录的 summary.json 作为对比基线列
  --tag <label>               本次评测标签（默认时间戳）
"#
    );
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "bench=info,translate=info,common=warn".into()),
        )
        .init();

    let cli = parse_args()?;
    let root = bench_root();

    if cli.list || cli.case_name.is_none() {
        let cases = load_all_cases(&root)?;
        println!("Available benchmarks ({}):\n", cases.len());
        for c in &cases {
            let src_ok = c.resolve_source(&root).exists();
            let ref_status = match c.resolve_reference(&root) {
                Some(p) if p.exists() => "yes",
                Some(_) => "missing",
                None => "none",
            };
            println!(
                "  - {:<16} | {} (src={}, ref={}, default_chapters={:?})",
                c.name,
                c.title,
                if src_ok { "ready" } else { "MISSING" },
                ref_status,
                c.default_chapters
            );
            if !c.description.is_empty() {
                println!("    {}", c.description);
            }
        }
        if !cli.list {
            println!("\nTip: run `cargo run -p bench -- --case shoshimin --from-db ../runtime-data/app.db --tag baseline`");
        }
        return Ok(());
    }

    let case = load_case(&root, cli.case_name.as_deref().unwrap())?;
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let tag = cli.tag.clone().unwrap_or_else(|| ts.clone());
    let out_dir = root.join("runs").join(format!("{}-{}-{}", case.name, sanitize_tag(&tag), ts));
    std::fs::create_dir_all(&out_dir)?;

    let baseline_map = load_baseline_map(cli.compare_dir.as_deref())?;
    let compare_tag = baseline_map.as_ref().map(|(t, _)| t.clone());
    let ref_chapters = load_reference_chapters(&case, &root).await?;

    let started = Instant::now();
    let (db_conn, novel_id, mode, model_name, chapter_filter) = if let Some(ref existing_db) = cli.from_db {
        let abs = std::fs::canonicalize(existing_db)
            .with_context(|| format!("--from-db not found: {}", existing_db.display()))?;
        let conn = db::init_db(&format!("sqlite:{}?mode=ro", abs.display())).await?;
        let novel = novels::Entity::find()
            .order_by_desc(novels::Column::CreatedAt)
            .one(&conn)
            .await?
            .context("no novels found in --from-db")?;
        let filter = cli.chapters.clone();
        (conn, novel.id, "export-from-db".to_string(), "existing-db".to_string(), filter)
    } else {
        let cfg = Arc::new(Config::load().context("failed to load backend-config.toml")?);
        let model = cfg.active_provider().default_model.clone();
        let llm = Arc::new(LlmClient::with_provider_default_model(cfg.active_provider()));

        let (conn, novel_id) = if let Some(ref reuse) = cli.reuse_db {
            let target_db = out_dir.join("bench.db");
            std::fs::copy(reuse, &target_db)
                .with_context(|| format!("failed to copy --reuse-db {}", reuse.display()))?;
            let conn = db::init_db(&format!("sqlite:{}?mode=rwc", target_db.display())).await?;
            let novel = novels::Entity::find()
                .order_by_desc(novels::Column::CreatedAt)
                .one(&conn)
                .await?
                .context("no novel found in --reuse-db")?;
            (conn, novel.id)
        } else {
            let target_db = out_dir.join("bench.db");
            let conn = db::init_db(&format!("sqlite:{}?mode=rwc", target_db.display())).await?;
            let src_path = case.resolve_source(&root);
            if !src_path.exists() {
                bail!("source EPUB missing: {}", src_path.display());
            }
            let novel_id = import_epub(&conn, &src_path, cfg.section_split_target_scalar_count as usize).await?;
            (conn, novel_id)
        };

        let cancel = CancellationToken::new();
        let boot = BootStrapNode::new(conn.clone(), Arc::clone(&llm), Arc::clone(&cfg));
        let job = boot.get_or_create_job(&novel_id).await?;
        boot.do_bootstrap(&job, &novel_id, cancel.clone()).await?;

        let selected = cli
            .chapters
            .clone()
            .unwrap_or_else(|| case.default_chapters.clone());

        let mode = if cli.only_bootstrap {
            "bootstrap-only".to_string()
        } else {
            let orch = Orchestrator::new(conn.clone(), Arc::clone(&llm), Arc::clone(&cfg));
            let all_ch = chapters::Entity::find()
                .filter(chapters::Column::NovelId.eq(&novel_id))
                .order_by_asc(chapters::Column::ChapterIdx)
                .all(&conn)
                .await?;
            for ch in all_ch {
                let idx = ch.chapter_idx as usize;
                if !selected.is_empty() && !selected.contains(&idx) {
                    continue;
                }
                tracing::info!(chapter_idx = idx, title = ?ch.title, "bench: translating chapter");
                orch.translate_chapter(&ch.id, cancel.clone()).await?;
            }
            format!("live(chapters={selected:?})")
        };

        let filter = if cli.only_bootstrap {
            Some(vec![])
        } else if selected.is_empty() {
            None
        } else {
            Some(selected)
        };
        (conn, novel_id, mode, model, filter)
    };

    let elapsed_secs = started.elapsed().as_secs_f64();
    let report = build_report(
        &db_conn,
        &novel_id,
        &case,
        &tag,
        &mode,
        &model_name,
        elapsed_secs,
        chapter_filter.as_deref(),
        &ref_chapters,
        baseline_map.as_ref().map(|(_, m)| m),
        compare_tag,
    )
    .await?;

    write_run_artifacts(&out_dir, &report)?;

    println!("\n=== Bench Complete: {} [{}] ===", case.name, tag);
    println!("  Sections : {}/{} translated (failed={})", report.metrics.translated_sections, report.metrics.total_sections, report.metrics.failed_sections);
    println!("  Issues   : quotes={}, romaji={}, kana={}, src_leak={}, target_miss={}, colloquial={}",
        report.metrics.unbalanced_quote_sections,
        report.metrics.romaji_honorific_hits,
        report.metrics.kana_leak_hits,
        report.metrics.glossary_source_leak_hits,
        report.metrics.glossary_target_miss_hits,
        report.metrics.colloquial_hint_hits,
    );
    println!("  Report   : {}", out_dir.join("report.html").display());
    println!("  JSON     : {}", out_dir.join("summary.json").display());
    Ok(())
}

fn sanitize_tag(tag: &str) -> String {
    tag.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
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

        let mut sec_reports = Vec::new();
        for s in sec_rows {
            metrics.total_sections += 1;
            if s.translation_status == chapter_section_status::TRANSLATED {
                metrics.translated_sections += 1;
            } else if s.translation_status == chapter_section_status::FAILED {
                metrics.failed_sections += 1;
            }

            let diag = analyze_section(&s.source_text, &s.translation_text, &glossary);
            if diag.unbalanced_quotes {
                metrics.unbalanced_quote_sections += 1;
            }
            metrics.romaji_honorific_hits += diag.romaji_honorifics.len();
            metrics.kana_leak_hits += diag.kana_leaks.len();
            metrics.glossary_source_leak_hits += diag.glossary_source_leaks.len();
            metrics.glossary_target_miss_hits += diag.glossary_target_misses.len();
            metrics.colloquial_hint_hits += diag.colloquial_hints.len();
            if diag.length_ratio > 0.0 {
                ratio_sum += diag.length_ratio;
                ratio_cnt += 1;
            }

            // 按 section 在本章原文的字符起止比例，近似切出对应参照译文段方便人眼对照
            let reference_slice = ref_full.as_ref().map(|full| {
                let start_f = (s.source_text_scalar_start.max(0) as f64) / (src_total_chars as f64);
                let end_f = (s.source_text_scalar_end.max(0) as f64) / (src_total_chars as f64);
                let rs = ((start_f * ref_total_chars as f64).floor() as usize).min(ref_total_chars);
                let re = ((end_f * ref_total_chars as f64).ceil() as usize).min(ref_total_chars);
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
