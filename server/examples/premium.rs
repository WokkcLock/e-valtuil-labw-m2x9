//! 精翻管道测试入口。
//!
//! Usage:
//!   cargo run --example premium
//!
//! 直接修改 main() 中的常量即可控制行为。

use std::path::Path;

use anyhow::{Context, Result};
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ConnectionTrait, DatabaseConnection, Statement};
use uuid::Uuid;

use elab_server::config::Config;
use elab_server::db;
use elab_server::entities;
use elab_server::modules::novel::parser;
use elab_server::modules::translation::premium::PremiumPipeline;
use elab_server::modules::translation::splitter::split_by_sentences;

const DB_PATH: &str = "tmp-dir/premium_test.db";

// ── 在这里修改 ──────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
    // let epub_path = Path::new("tmp-dir/exak.epub");
    // let db = init_db(false).await?;
    // let novel_id = import_epub(&db, epub_path).await?;

    let novel_id = "n_test_019e93e1-0bf1-7a81-a436-950726550fc7";
    let db = init_db(false).await?;
    run_with_id(db, novel_id).await?;
    Ok(())
}

// ── 以下是实现 ──────────────────────────────────────────────────────────
async fn run_with_id(db: DatabaseConnection, novel_id: &str) -> Result<()> {
    println!("\n--- Premium Pipeline ---");
    let pipeline = PremiumPipeline::new(db);
    pipeline.run(&novel_id).await?;

    println!("\n=== Done ===");
    println!("db: {}", DB_PATH);
    Ok(())
}

async fn run(epub_path: &str) -> Result<()> {
    let epub_path = Path::new(epub_path);
    anyhow::ensure!(
        epub_path.exists(),
        "EPUB not found: {}",
        epub_path.display()
    );

    tracing_subscriber::fmt()
        .with_env_filter("elab_server=debug")
        .with_target(false)
        .init();

    // Config + DB
    let cfg = Config::load().context("failed to load config")?;
    println!(
        "[config] provider={:?}, model={}",
        cfg.active_provider().kind,
        cfg.resolve_model_config(None).model
    );

    let db = init_db(false).await?;

    // Parse + insert
    let novel_id = import_epub(&db, epub_path).await?;

    run_with_id(db, &novel_id).await?;
    Ok(())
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
        all_prefetched: Set(false),
        series_id: Set(None),
        premium_status: Set(None),
        bootstrap_data_json: Set(None),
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
            source_text_hash: Set(String::new()),
            normalized_text: Set(ch.normalized_text.clone()),
            source_text_scalar_count: Set(char_count as i64),
            is_prefetch: Set(false),
            translated_title: Set(None),
            premium_status: Set(None),
            summary: Set(None),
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
        "glossary_proposals",
        "glossary_entries",
        "translation_results",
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
