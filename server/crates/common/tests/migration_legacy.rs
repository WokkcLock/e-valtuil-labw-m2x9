//! 旧库（20261216000002 之后的形态）升级到 per-(chapter, pipeline) 译文的迁移测试。
//!
//! 用内存库手工建 chapters / translation_jobs / glossary_entries 三张表的旧形态，
//! 跑一遍 20261216000003 迁移，断言：译文不回填、chapters 四列删除、
//! glossary_entries 删除、旧 job 行的 status / mode / stage 归一化。

use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};

const MIGRATION: &str = include_str!("../../../migrations/20261216000003_per_pipeline_translations.sql");

/// 旧 schema：只建迁移涉及的三张表，列按 20261216000002 之后的形态。
const LEGACY_SCHEMA: &str = r#"
CREATE TABLE chapters (
    id TEXT PRIMARY KEY,
    novel_id TEXT NOT NULL,
    idx INTEGER NOT NULL,
    title TEXT,
    chapter_kind TEXT NOT NULL DEFAULT 'story',
    source_text TEXT NOT NULL,
    normalized_text TEXT NOT NULL DEFAULT '',
    source_doc_json TEXT NOT NULL DEFAULT '',
    source_text_scalar_count INTEGER NOT NULL DEFAULT 0,
    summary TEXT,
    translated_title TEXT,
    translation_text TEXT NOT NULL DEFAULT '',
    translation_doc_json TEXT NOT NULL DEFAULT '',
    translation_status TEXT NOT NULL DEFAULT 'no_translate'
);
CREATE INDEX idx_chapters_novel_idx ON chapters(novel_id, idx);

CREATE TABLE translation_jobs (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued',
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    job_kind TEXT NOT NULL DEFAULT 'prefetch_chapters',
    checkpoint_json TEXT NOT NULL DEFAULT '[]',
    pipeline_name TEXT NOT NULL DEFAULT 'bootstrap_qa',
    mode TEXT NOT NULL DEFAULT 'translate',
    progress_total INTEGER NOT NULL DEFAULT 0,
    progress_done INTEGER NOT NULL DEFAULT 0,
    progress_unit TEXT NOT NULL DEFAULT 'block'
);

CREATE TABLE glossary_entries (
    id TEXT PRIMARY KEY,
    scope_type TEXT NOT NULL,
    scope_id TEXT,
    source_term TEXT,
    target_term TEXT,
    term_type TEXT NOT NULL,
    status TEXT NOT NULL,
    origin TEXT NOT NULL,
    priority INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_glossary_entries_status ON glossary_entries(status);
"#;

async fn legacy_pool() -> SqlitePool {
    // 内存库每个连接各一份，限制单连接保证 schema 与迁移落在同一个库
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    sqlx::raw_sql(LEGACY_SCHEMA).execute(&pool).await.unwrap();

    sqlx::query(
        "INSERT INTO chapters (id, novel_id, idx, title, chapter_kind, source_text, translation_text, translation_doc_json, translation_status) VALUES (?1, 'n1', 1, 't1', 'story', 'A', 'A 译', ?2, 'translated'), (?3, 'n1', 2, 't2', 'story', 'B', '', '', 'no_translate')",
    )
    .bind("c1")
    .bind(r#"{"pipeline_name":"jsonl_window"}"#)
    .bind("c2")
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO glossary_entries (id, scope_type, scope_id, term_type, status, origin, priority, created_at, updated_at) VALUES ('g1', 'novel', 'n1', 'person', 'approved', 'user', 1, 0, 0)",
    )
    .execute(&pool)
    .await
    .unwrap();

    for (id, status, pipeline_name, mode) in [
        ("j_analyze_bootstrap_qa", "running", "bootstrap_qa", "analyze"),
        ("j_analyze_jsonl_window", "running", "jsonl_window", "analyze"),
        ("j_bootstrap", "bootstrap", "bootstrap_qa", "translate"),
        ("j_translating", "translating", "bootstrap_qa", "translate"),
        ("j_queued", "queued", "bootstrap_qa", "translate"),
    ] {
        sqlx::query("INSERT INTO translation_jobs (id, user_id, novel_id, status, pipeline_name, mode) VALUES (?1, 'u1', 'n1', ?2, ?3, ?4)")
            .bind(id)
            .bind(status)
            .bind(pipeline_name)
            .bind(mode)
            .execute(&pool)
            .await
            .unwrap();
    }

    pool
}

async fn column_names(pool: &SqlitePool, table: &str) -> Vec<String> {
    sqlx::query(&format!("PRAGMA table_info({table})"))
        .fetch_all(pool)
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get::<String, _>("name").unwrap())
        .collect()
}

async fn table_exists(pool: &SqlitePool, table: &str) -> bool {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1")
        .bind(table)
        .fetch_one(pool)
        .await
        .unwrap()
        > 0
}

async fn job_row(pool: &SqlitePool, id: &str) -> (String, String, String) {
    let row = sqlx::query("SELECT status, stage, mode FROM translation_jobs WHERE id = ?1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap();
    (
        row.try_get("status").unwrap(),
        row.try_get("stage").unwrap(),
        row.try_get("mode").unwrap(),
    )
}

#[tokio::test]
async fn test_migration_normalizes_legacy_job_rows() {
    let pool = legacy_pool().await;

    sqlx::raw_sql(MIGRATION).execute(&pool).await.unwrap();

    // chapter_translations 存在且为空（旧译文不回填，随 chapters 四列一起丢弃）
    assert!(table_exists(&pool, "chapter_translations").await);
    let translated: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chapter_translations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(translated, 0);

    // chapters 不再有四个译文列，其余列保留
    let columns = column_names(&pool, "chapters").await;
    for dropped in ["translated_title", "translation_text", "translation_doc_json", "translation_status"] {
        assert!(!columns.contains(&dropped.to_string()), "chapters 仍含列 {dropped}");
    }
    for kept in ["id", "novel_id", "idx", "source_doc_json"] {
        assert!(columns.contains(&kept.to_string()), "chapters 缺少列 {kept}");
    }

    // glossary_entries 不存在
    assert!(!table_exists(&pool, "glossary_entries").await);

    // translation_jobs 有 stage 列，旧 job 行的 status / mode / stage 归一化
    assert!(column_names(&pool, "translation_jobs").await.contains(&"stage".to_string()));
    assert_eq!(job_row(&pool, "j_analyze_bootstrap_qa").await, ("running".into(), "".into(), "bootstrap".into()));
    assert_eq!(job_row(&pool, "j_analyze_jsonl_window").await, ("running".into(), "".into(), "glossary".into()));
    assert_eq!(job_row(&pool, "j_bootstrap").await, ("running".into(), "bootstrap".into(), "translate".into()));
    assert_eq!(job_row(&pool, "j_translating").await, ("running".into(), "translating".into(), "translate".into()));
    assert_eq!(job_row(&pool, "j_queued").await, ("queued".into(), "".into(), "translate".into()));
}
