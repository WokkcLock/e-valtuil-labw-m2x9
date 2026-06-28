//! 精翻管道测试入口。
//!
//! Usage:
//!   cargo run --example premium
//!
//! 直接修改 main() 中的常量即可控制行为。

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use elab_server::modules::translation::llm_client::LlmClient;
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ConnectionTrait, DatabaseConnection, Statement};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::fmt::time::ChronoLocal;
use uuid::Uuid;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

use elab_server::config::Config;
use elab_server::contants::{chapter_section_status, chapter_status};
use elab_server::db;
use elab_server::entities;
use elab_server::modules::novel::parser;
use elab_server::modules::translation::premium::{PremiumPipeline, ResumeOptions};
use elab_server::modules::translation::splitter::split_by_sentences;

const DB_PATH: &str = "tmp-dir/premium_test.db";

// ── 在这里修改 ──────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
    // 初始化火焰图

    // 初始化日志：文件（JSON，持久化可查询）+ console（人类可读）
    // 日志写到 ./logs/premium.log.YYYY-MM-DD（按天 rolling）
    // let now_time_str = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
    // let file_appender = tracing_appender::rolling::never("tmp-dir/logs", & format!("premium-example-{}.log", now_time_str));

    // 暂时固定一个日志
    let file_appender = tracing_appender::rolling::never("tmp-dir/logs", "premium-example.log");
    let (file_writer, _log_guard) = tracing_appender::non_blocking(file_appender);

    // 定义好 timer，两个 layer 都用同一个格式
    // 此处为读取系统时区
    let timer = ChronoLocal::new("%Y-%m-%d %H:%M:%S%.3f".to_string());

    tracing_subscriber::registry()
        .with(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "elab_server=trace,premium=trace".into()),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_timer(timer.clone())
                .with_writer(file_writer),
        ) // 文件：JSON（jq 可查）
        .with(
            tracing_subscriber::fmt::layer()
                .with_timer(timer)
                .with_writer(std::io::stderr),
        ) // console：人类可读
        .init();

    // 按需二选一：
    //   clear_run()                 —— 清库重导，从头跑完整流程
    int_run("n_test_019f0505-8847-7ac2-a844-ffeab6d28787").await?;       // —— 断点续跑（不清库，重试失败段）；novel_id 从 DB 查
    // clear_run().await?;
    Ok(())
}

/// 通过 novel_id 中断重新运行（重试失败段）
async fn int_run(novel_id: &str) -> Result<()> {
    let db = init_db(false).await?;
    let (config, llm_client) = init_dep_mid()?;

    let pipeline = PremiumPipeline::new(db, Arc::new(config), Arc::new(llm_client));
    // example 场景无外部 cancel：构造一个未触发的 token；
    // job_id 用 novel_id 占位（tracing task_id 仅做日志维度过滤）。
    pipeline
        .resume(
            novel_id,
            &ResumeOptions { retry_failed: true },
            CancellationToken::new(),
            novel_id,
        )
        .await?;

    println!("\n=== Done ===");
    println!("db: {}", DB_PATH);
    Ok(())
}

/// 清理数据库后重新运行（全新导入 + 全流程）
async fn clear_run() -> Result<()> {
    let epub_path = Path::new("tmp-dir/exac.epub"); // 小市民
    let db = init_db(true).await?;
    let novel_id = import_epub(&db, epub_path).await?;
    let (config, llm_client) = init_dep_mid()?;

    let pipeline = PremiumPipeline::new(db, Arc::new(config), Arc::new(llm_client));
    pipeline
        .resume(
            &novel_id,
            &ResumeOptions::default(),
            CancellationToken::new(),
            &novel_id,
        )
        .await?;

    println!("\n=== Done ===");
    println!("db: {}", DB_PATH);
    Ok(())
}

fn init_dep_mid() -> Result<(Config, LlmClient)> {
    let config = Config::load()?;

    // 连接数据库/
    let llm_client = LlmClient::with_provider_default_model(config.active_provider());

    Ok((config, llm_client))
}

/// 初始化临时数据库，可选清空数据。
async fn init_db(reset: bool) -> Result<DatabaseConnection> {
    std::fs::create_dir_all("tmp-dir").context("create tmp-dir")?;
    let db_url = format!("sqlite:{}?mode=rwc", DB_PATH);
    let db = db::init_db(&db_url).await.context("failed to init db")?;
    println!("[db] {}", DB_PATH);

    if reset {
        clear_all_data(&db).await?;
        println!("[db] all data cleared");
    }

    Ok(db)
}

/// 解析 EPUB 并写入数据库，返回 novel_id。
async fn import_epub(db: &DatabaseConnection, epub_path: &Path) -> Result<String> {
    println!("\n--- Parse ---");
    let result = parser::parse_novel(epub_path, "epub").await?;
    println!("title:    {}", result.title);
    println!("author:   {:?}", result.author);
    println!("chapters: {}", result.chapters.len());

    let cfg = Config::load().context("failed to load config")?;
    let section_target = cfg.section_split_target_scalar_count as usize;

    let now = chrono::Utc::now().timestamp();
    let novel_id = format!("n_test_{}", Uuid::now_v7());

    entities::novels::ActiveModel {
        id: Set(novel_id.clone()),
        user_id: Set("test_user".into()),
        folder_id: Set(None),
        title: Set(result.title.clone()),
        author: Set(result.author.clone()),
        format: Set("epub".into()),
        source_filename: Set("test.epub".into()),
        storage_path: Set(epub_path.to_string_lossy().into()),
        cover_path: Set(None),
        filesize_bytes: Set(0),
        source_language: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        series_id: Set(None),
    }
    .insert(db)
    .await?;

    let mut chapter_ids = Vec::new();
    println!("\n--- Chapters ---");
    for (i, ch) in result.chapters.iter().enumerate() {
        let char_count = ch.normalized_text.chars().count();
        let ch_id = format!("ch_test_{}", Uuid::now_v7());
        chapter_ids.push(ch_id.clone());

        entities::chapters::ActiveModel {
            id: Set(ch_id),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(i as i64),
            title: Set(ch.title.clone()),
            source_text: Set(ch.source_text.clone()),
            normalized_text: Set(ch.normalized_text.clone()),
            source_text_scalar_count: Set(char_count as i64),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_status: Set(chapter_status::NO_TRANSLATE.into()),
        }
        .insert(db)
        .await?;

        let splits = split_by_sentences(&ch.normalized_text, section_target);
        println!(
            "  {:3} | {:6} chars | {:2} sections | {:?}",
            i + 1,
            char_count,
            splits.len(),
            ch.title
        );

        for (j, split) in splits.into_iter().enumerate() {
            let scalar_count = split.source_text.chars().count() as i64;
            entities::chapter_sections::ActiveModel {
                id: Set(format!("s_test_{}", Uuid::now_v7())),
                chapter_id: Set(chapter_ids[i].clone()),
                novel_id: Set(novel_id.clone()),
                section_idx: Set(j as i64),
                source_text_scalar_start: Set(split.source_text_scalar_start as i64),
                source_text_scalar_end: Set(split.source_text_scalar_end as i64),
                source_text: Set(split.source_text),
                source_text_scalar_count: Set(scalar_count),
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

/// 清空所有业务数据，保留表结构。
async fn clear_all_data(db: &DatabaseConnection) -> Result<(), sea_orm::DbErr> {
    let tables = [
        "glossary_entries",
        "translation_jobs",
        "chapter_sections",
        "chapters",
        "reading_progress",
        "novels",
        "series",
        "folders",
        "sessions",
        "audit_logs",
        "email_verification_codes",
        "users",
    ];

    for table in &tables {
        db.execute(Statement::from_string(
            sea_orm::DatabaseBackend::Sqlite,
            format!("DELETE FROM {}", table),
        ))
        .await?;
    }

    Ok(())
}
