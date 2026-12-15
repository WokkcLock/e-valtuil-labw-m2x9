//! crate 级测试夹具：跑过 migration 的临时库与不可达的 dummy LLM 客户端。
//!
//! 供根目录模块（`contract` / `worker`）与 `pipelines/` 下各流水线的测试共用，
//! 避免根目录模块为了取测试夹具而反向依赖某一条具体流水线。

use common::db;
use common::entities::{chapter_translations, chapters, novels, translation_jobs};
use common::error::AppError;
use sea_orm::{ActiveModelTrait, ActiveValue::Set, DatabaseConnection};

/// 取出内部错误携带的原始消息。`AppError::Internal` 的 `Display` 只给出笼统的
/// “internal server error”，断言错误细节时要走这里。
pub fn internal_message(err: &AppError) -> String {
    match err {
        AppError::Internal(inner) => format!("{inner:#}"),
        other => format!("{other:?}"),
    }
}

fn test_db_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("elab-test-dbs")
}

/// 建一个跑过 migration 的临时 DB（文件型，唯一路径避免测试间污染）。
pub async fn setup_test_db() -> DatabaseConnection {
    static CLEANED: std::sync::Once = std::sync::Once::new();
    CLEANED.call_once(clean_stale_test_dbs);
    let dir = test_db_dir();
    std::fs::create_dir_all(&dir).ok();
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::SeqCst);
    let thread_id = format!("{:?}", std::thread::current().id());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = dir.join(format!("test_{nanos}_{seq}_{thread_id}.db"));
    let url = format!("sqlite:{}?mode=rwc", path.display());
    db::init_db(&url).await.expect("init test db failed")
}

/// 清理 `dir` 下 mtime 早于 `cutoff` 的测试库（`test_*.db*` / `premium_test.db*`）。
/// 抽成接 `cutoff` 的自由函数便于独立测试（用独立子目录，不干扰并发测试的 tmp-dir）。
pub fn clean_stale_test_dbs_in(dir: &str, cutoff: std::time::SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Some(name) = e.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let is_test_db = (name.starts_with("test_") || name.starts_with("premium_test"))
            && (name.ends_with(".db") || name.ends_with(".db-shm") || name.ends_with(".db-wal"));
        if !is_test_db {
            continue;
        }
        // 只删早于 cutoff 的（本次 cargo test 新建的 mtime 很新，不会被误删）
        if let Ok(meta) = e.metadata()
            && let Ok(modified) = meta.modified()
            && modified <= cutoff
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// 清理临时目录下 >60s 的旧测试库（setup_test_db 的 Once 入口）。
fn clean_stale_test_dbs() {
    let cutoff = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(60))
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let dir = test_db_dir();
    if let Some(s) = dir.to_str() {
        clean_stale_test_dbs_in(s, cutoff);
    }
}

/// 构造指向不可达本地地址的测试用 `LlmClient` 与 `Config`（用于验证无 LLM 调用路径）。
pub fn dummy_llm_and_config() -> (
    std::sync::Arc<crate::llm_client::LlmClient>,
    std::sync::Arc<common::config::Config>,
) {
    let llm_cfg = common::config::LlmConfig::from_toml_str(
        r#"
[llm]
active_provider = "dummy"

[providers.dummy]
type = "openai_chat"
base_url = "http://127.0.0.1:1"
api_key = "test-key"
default_model = "dummy-model"
timeout_seconds = 1
"#,
    )
    .expect("parse dummy llm config");
    let config = llm_cfg
        .to_translation_config("dummy")
        .expect("build dummy config");
    let (_, provider) = llm_cfg
        .resolve_provider(Some("dummy"))
        .expect("resolve dummy provider");
    let client = crate::llm_client::LlmClient::with_provider_default_model(provider.clone());
    (std::sync::Arc::new(client), std::sync::Arc::new(config))
}

/// 测试 id：`前缀_uuidv7`，各测试并行插入互不冲突。
pub fn uid(prefix: &str) -> String {
    format!("{}_{}", prefix, uuid::Uuid::now_v7())
}

/// 插一条小说行（章节、任务、术语等表对它有外键约束）。
pub async fn insert_novel(db: &DatabaseConnection, novel_id: &str) {
    let now = chrono::Utc::now().timestamp();
    novels::ActiveModel {
        id: Set(novel_id.into()),
        user_id: Set("u".into()),
        folder_id: Set(None),
        title: Set("t".into()),
        author: Set(None),
        format: Set("epub".into()),
        source_filename: Set("t.epub".into()),
        storage_path: Set("t".into()),
        cover_path: Set(None),
        filesize_bytes: Set(0),
        source_language: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        series_id: Set(None),
    }
    .insert(db)
    .await
    .expect("insert novel");
}

/// 插一条带 `source_doc_json` 的章节行。
#[allow(clippy::too_many_arguments)]
pub async fn insert_chapter(
    db: &DatabaseConnection,
    novel_id: &str,
    chapter_id: &str,
    chapter_idx: i64,
    chapter_kind: &str,
    doc: &common::doc_ir::ChapterDocument,
) -> chapters::Model {
    let plain = doc.to_plain_text();
    chapters::ActiveModel {
        id: Set(chapter_id.into()),
        novel_id: Set(novel_id.into()),
        chapter_idx: Set(chapter_idx),
        title: Set(Some("t".into())),
        chapter_kind: Set(chapter_kind.into()),
        source_text: Set(plain.clone()),
        normalized_text: Set(plain.clone()),
        source_doc_json: Set(serde_json::to_string(doc).expect("serialize doc")),
        source_text_scalar_count: Set(i64::try_from(plain.chars().count()).unwrap_or(i64::MAX)),
        summary: Set(None),
    }
    .insert(db)
    .await
    .expect("insert chapter")
}

/// 插一条 `chapter_translations` 行（某条流水线对某章的整章译文）。
pub async fn insert_translation(
    db: &DatabaseConnection,
    chapter_id: &str,
    pipeline_name: &str,
    text: &str,
    status: &str,
) -> chapter_translations::Model {
    chapter_translations::ActiveModel {
        chapter_id: Set(chapter_id.into()),
        pipeline_name: Set(pipeline_name.into()),
        translation_text: Set(text.into()),
        translation_doc_json: Set(String::new()),
        translation_status: Set(status.into()),
        translated_title: Set(None),
        updated_at: Set(chrono::Utc::now().timestamp()),
    }
    .insert(db)
    .await
    .expect("insert chapter translation")
}

/// 插一条 premium 任务行。
pub async fn insert_premium_job(
    db: &DatabaseConnection,
    job_id: &str,
    novel_id: &str,
    pipeline_name: &str,
    status: &str,
) -> translation_jobs::Model {
    let now = chrono::Utc::now().timestamp();
    translation_jobs::ActiveModel {
        id: Set(job_id.into()),
        user_id: Set("u".into()),
        novel_id: Set(novel_id.into()),
        status: Set(status.into()),
        created_at: Set(now),
        updated_at: Set(now),
        job_kind: Set("premium".into()),
        checkpoint_json: Set(String::new()),
        pipeline_name: Set(pipeline_name.into()),
        mode: Set("translate".into()),
        progress_total: Set(0),
        progress_done: Set(0),
        progress_unit: Set("block".into()),
        stage: Set(String::new()),
    }
    .insert(db)
    .await
    .expect("insert job")
}

#[cfg(test)]
mod tests {
    use super::{clean_stale_test_dbs_in, setup_test_db};
    use common::entities::novels;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait};

    #[tokio::test]
    async fn setup_test_db_runs_migrations() {
        let db = setup_test_db().await;
        let now = chrono::Utc::now().timestamp();
        let am = novels::ActiveModel {
            id: Set("n_test_smoke".into()),
            user_id: Set("u".into()),
            folder_id: Set(None),
            title: Set("t".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("t.epub".into()),
            storage_path: Set("t".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        };
        am.insert(&db).await.expect("insert novel");
        let one = novels::Entity::find_by_id("n_test_smoke")
            .one(&db)
            .await
            .unwrap();
        assert!(one.is_some(), "novel 应能查回，说明 migration 已跑通");
    }

    #[test]
    fn clean_stale_removes_old_test_dbs_keeps_others() {
        use std::time::SystemTime;
        // 独立子目录，避免干扰并发测试目录
        let dir = std::env::temp_dir().join(format!(
            "elab-clean-test-{}",
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = dir.to_string_lossy().to_string();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(format!("{dir}/test_old.db"), b"").unwrap();
        std::fs::write(format!("{dir}/test_old.db-wal"), b"").unwrap();
        std::fs::write(format!("{dir}/premium_test.db"), b"").unwrap();
        std::fs::write(format!("{dir}/keep.json"), b"").unwrap();
        std::fs::write(format!("{dir}/other.txt"), b"").unwrap();

        // cutoff = now → mtime ≤ now 的 test_*/premium_test 库被删；非 db 文件保留
        clean_stale_test_dbs_in(&dir, SystemTime::now());

        let remaining: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(
            !remaining.iter().any(|s| s == "test_old.db"),
            "旧 test db 应删"
        );
        assert!(
            !remaining.iter().any(|s| s == "test_old.db-wal"),
            "旧 db-wal 应删"
        );
        assert!(
            !remaining.iter().any(|s| s == "premium_test.db"),
            "premium_test.db 应删"
        );
        assert!(
            remaining.iter().any(|s| s == "keep.json"),
            "非 db 文件应保留"
        );
        assert!(
            remaining.iter().any(|s| s == "other.txt"),
            "非 test_ 前缀文件应保留"
        );

        std::fs::remove_dir_all(&dir).ok();
    }
}
