pub mod agents;
pub mod context;
pub mod orchestrator;
pub mod bootstrap;
pub mod segment;
pub mod types;

use std::sync::Arc;

use sea_orm::DatabaseConnection;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::contants::{chapter_section_status, chapter_status, premium_job_status};
use crate::error::AppResult;
use crate::modules::translation::llm_client::LlmClient;
use crate::modules::translation::premium::bootstrap::BootStrapNode;
use crate::modules::translation::premium::orchestrator::Orchestrator;

/// 断点续跑选项
pub struct ResumeOptions {
    /// true: 入口层先把 failed section 重置为 no_translate 再续跑（重试失败段）
    pub retry_failed: bool,
}
impl Default for ResumeOptions {
    fn default() -> Self {
        Self { retry_failed: false }
    }
}

/// 精翻 pipeline 入口
pub struct PremiumPipeline {
    db: DatabaseConnection,
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
}

impl PremiumPipeline {
    pub fn new(db: DatabaseConnection, config: Arc<Config>, llm_client: Arc<LlmClient>) -> Self {
        PremiumPipeline { db, config, llm_client }
    }

    /// 统一入口：根据当前进度决定走 bootstrap 还是直接续跑翻译。
    /// - retry_failed=true 时先把 failed section 重置为 no_translate
    /// - job 不存在或仍在 bootstrap 阶段时补做 bootstrap
    /// - 调用 Orchestrator::resume_chapter_loop 续跑（幂等：跳过已 translated）
    /// - 全部章节 settled 时标 job 为 done
    ///
    /// `cancel`：外部传入的取消令牌；用户 cancel 时本方法与下游循环会在检查点提前退出。
    /// `job_id`：用作 tracing span 的 task_id，便于日志按任务维度过滤。
    pub async fn resume(
        &self,
        novel_id: &str,
        options: &ResumeOptions,
        cancel: CancellationToken,
        job_id: &str,
    ) -> AppResult<()> {
        // 建立 task_id span，下游所有日志自动带上 task_id 字段
        let span = tracing::info_span!("task", task_id = %job_id);
        let _enter = span.enter();

        // 1. failed 策略
        if options.retry_failed {
            reset_failed_sections(&self.db, novel_id).await?;
        }
        // 2. 决定是否需要 bootstrap（job 不存在 或 还在 bootstrap 阶段）
        let job_status = find_premium_job_status(&self.db, novel_id).await?;
        if matches!(job_status.as_deref(), None | Some(premium_job_status::BOOTSRAP)) {
            let node = BootStrapNode::new(
                self.db.clone(),
                Arc::clone(&self.llm_client),
                Arc::clone(&self.config),
            );
            let job = node.get_or_create_job(novel_id).await?;
            // do_bootstrap 完成时会把 status 推进到 translating
            node.do_bootstrap(&job, novel_id, cancel.clone()).await?;
        }

        // 检查点：bootstrap 后若已取消，直接返回（不进入翻译循环）
        if cancel.is_cancelled() {
            tracing::info!("resume cancelled after bootstrap, exit");
            return Ok(());
        }

        // 3. 翻译续跑（幂等：跳过已 translated，处理未完成 / failed-reset）
        let orch = Orchestrator::new(
            self.db.clone(),
            Arc::clone(&self.llm_client),
            Arc::clone(&self.config),
        );
        orch.resume_chapter_loop(novel_id, cancel.clone()).await?;
        // 4. 全部章节 settled（无 no_translate/translating）时标 done
        if all_chapters_settled(&self.db, novel_id).await? {
            mark_job_done(&self.db, novel_id).await?;
        }
        Ok(())
    }
}

// ── helpers（free function 形式，便于单测直接构造 db 即可验证）──

/// 查询当前 novel 的 premium job 状态；无 job 返回 None
async fn find_premium_job_status(
    db: &DatabaseConnection,
    novel_id: &str,
) -> AppResult<Option<String>> {
    use crate::entities::translation_jobs as J;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
    let job = J::Entity::find()
        .filter(J::Column::NovelId.eq(novel_id))
        .filter(J::Column::JobKind.eq("premium"))
        .one(db)
        .await?;
    Ok(job.map(|j| j.status))
}

/// 把指定 novel 下所有 failed section 重置为 no_translate，便于续跑时重试
async fn reset_failed_sections(db: &DatabaseConnection, novel_id: &str) -> AppResult<()> {
    use crate::entities::chapter_sections as S;
    use sea_orm::sea_query::Expr;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
    S::Entity::update_many()
        .col_expr(
            S::Column::TranslationStatus,
            Expr::value(chapter_section_status::NO_TRANSLATE),
        )
        .filter(S::Column::NovelId.eq(novel_id))
        .filter(S::Column::TranslationStatus.eq(chapter_section_status::FAILED))
        .exec(db)
        .await?;
    Ok(())
}

/// 全部章节是否都已 settled（既非 no_translate 也非 translating）
async fn all_chapters_settled(db: &DatabaseConnection, novel_id: &str) -> AppResult<bool> {
    use crate::entities::chapters as C;
    use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
    let unsettled = C::Entity::find()
        .filter(C::Column::NovelId.eq(novel_id))
        .filter(C::Column::TranslationStatus.is_in(vec![
            chapter_status::NO_TRANSLATE.to_string(),
            chapter_status::TRANSLATING.to_string(),
        ]))
        .count(db)
        .await?;
    Ok(unsettled == 0)
}

/// 把 novel 下的 premium job 标记为 done
async fn mark_job_done(db: &DatabaseConnection, novel_id: &str) -> AppResult<()> {
    use crate::entities::translation_jobs as J;
    use sea_orm::sea_query::Expr;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
    let now = chrono::Utc::now().timestamp();
    J::Entity::update_many()
        .col_expr(J::Column::Status, Expr::value(premium_job_status::DONE))
        .col_expr(J::Column::UpdatedAt, Expr::value(now))
        .filter(J::Column::NovelId.eq(novel_id))
        .filter(J::Column::JobKind.eq("premium"))
        .exec(db)
        .await?;
    Ok(())
}

#[cfg(test)]
pub mod test_support {
    use sea_orm::DatabaseConnection;
    use crate::db;

    /// 建一个跑过 migration 的临时 DB（文件型，唯一路径避免测试间污染）。
    pub async fn setup_test_db() -> DatabaseConnection {
        // 进程级一次性清理：测试库无自动删除，首次调用时清掉 >60s 的旧库
        // （本次新建的 mtime 很新，不受影响），防止 tmp-dir 无限累积。
        static CLEANED: std::sync::Once = std::sync::Once::new();
        CLEANED.call_once(clean_stale_test_dbs);
        // init_db 的 mode=rwc 会创建 db 文件，但目录要先存在
        std::fs::create_dir_all("tmp-dir").ok();
        // 并发跑多个测试时纳秒精度可能碰撞 → 同一 DB 被并发 migrate 报
        // UNIQUE constraint failed: _sqlx_migrations.version。
        // 叠加线程 id + 计数器保证唯一。
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::SeqCst);
        let thread_id = format!("{:?}", std::thread::current().id());
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = format!("tmp-dir/test_{nanos}_{seq}_{thread_id}.db");
        let url = format!("sqlite:{path}?mode=rwc");
        db::init_db(&url).await.expect("init test db failed")
    }

    /// 清理 `dir` 下 mtime 早于 `cutoff` 的测试库（`test_*.db*` / `premium_test.db*`）。
    /// 抽成接 `cutoff` 的自由函数便于独立测试（用独立子目录，不干扰并发测试的 tmp-dir）。
    pub fn clean_stale_test_dbs_in(dir: &str, cutoff: std::time::SystemTime) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
            let is_test_db = (name.starts_with("test_") || name.starts_with("premium_test"))
                && (name.ends_with(".db")
                    || name.ends_with(".db-shm")
                    || name.ends_with(".db-wal"));
            if !is_test_db {
                continue;
            }
            // 只删早于 cutoff 的（本次 cargo test 新建的 mtime 很新，不会被误删）
            if let Ok(meta) = e.metadata() {
                if let Ok(modified) = meta.modified() {
                    if modified <= cutoff {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        }
    }

    /// 清理 tmp-dir 下 >60s 的旧测试库（setup_test_db 的 Once 入口）。
    fn clean_stale_test_dbs() {
        let cutoff = std::time::SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(60))
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        clean_stale_test_dbs_in("tmp-dir", cutoff);
    }
}

#[cfg(test)]
mod test_support_tests {
    use super::test_support::setup_test_db;
    use crate::entities::novels;
    use sea_orm::{ActiveModelTrait, EntityTrait, ActiveValue::Set};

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
        let one = novels::Entity::find_by_id("n_test_smoke").one(&db).await.unwrap();
        assert!(one.is_some(), "novel 应能查回，说明 migration 已跑通");
    }

    #[test]
    fn clean_stale_removes_old_test_dbs_keeps_others() {
        use super::test_support::clean_stale_test_dbs_in;
        use std::time::SystemTime;
        // 独立子目录，避免干扰并发测试的 tmp-dir
        let dir = format!(
            "tmp-dir/clean_{}",
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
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
        assert!(!remaining.iter().any(|s| s == "test_old.db"), "旧 test db 应删");
        assert!(!remaining.iter().any(|s| s == "test_old.db-wal"), "旧 db-wal 应删");
        assert!(!remaining.iter().any(|s| s == "premium_test.db"), "premium_test.db 应删");
        assert!(remaining.iter().any(|s| s == "keep.json"), "非 db 文件应保留");
        assert!(remaining.iter().any(|s| s == "other.txt"), "非 test_ 前缀文件应保留");

        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod resume_helpers_tests {
    use super::test_support::setup_test_db;
    use super::{all_chapters_settled, mark_job_done, reset_failed_sections};
    use crate::contants::{chapter_section_status, chapter_status, premium_job_status};
    use crate::entities::{chapter_sections, chapters, novels, translation_jobs};
    use sea_orm::{
        ActiveModelTrait, ColumnTrait, EntityTrait, ActiveValue::Set,
       sea_query::Expr, QueryFilter,
    };
    use uuid::Uuid;

    fn uid(prefix: &str) -> String {
        format!("{}_{}", prefix, Uuid::now_v7())
    }

    async fn insert_novel(db: &sea_orm::DatabaseConnection, novel_id: &str) {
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
        .unwrap();
    }

    async fn insert_chapter(
        db: &sea_orm::DatabaseConnection,
        chapter_id: &str,
        novel_id: &str,
        idx: i64,
        status: &str,
    ) {
        chapters::ActiveModel {
            id: Set(chapter_id.into()),
            novel_id: Set(novel_id.into()),
            chapter_idx: Set(idx),
            title: Set(Some("t".into())),
            source_text: Set("".into()),
            normalized_text: Set("".into()),
            source_text_scalar_count: Set(0),
            summary: Set(None),
            translation_text: Set("".into()),
            translation_status: Set(status.into()),
        }
        .insert(db)
        .await
        .unwrap();
    }

    async fn insert_section(
        db: &sea_orm::DatabaseConnection,
        section_id: &str,
        chapter_id: &str,
        novel_id: &str,
        idx: i64,
        status: &str,
    ) {
        let now = chrono::Utc::now().timestamp();
        chapter_sections::ActiveModel {
            id: Set(section_id.into()),
            chapter_id: Set(chapter_id.into()),
            novel_id: Set(novel_id.into()),
            section_idx: Set(idx),
            source_text_scalar_start: Set(0),
            source_text_scalar_end: Set(0),
            source_text: Set("".into()),
            source_text_scalar_count: Set(0),
            status: Set("active".into()),
            translation_text: Set("".into()),
            translation_status: Set(status.into()),
            created_at: Set(now),
        }
        .insert(db)
        .await
        .unwrap();
    }

    async fn section_status(
        db: &sea_orm::DatabaseConnection,
        section_id: &str,
    ) -> String {
        chapter_sections::Entity::find_by_id(section_id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
            .translation_status
    }

    #[tokio::test]
    async fn reset_failed_sections_resets_only_failed() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;
        let ch_id = uid("ch");
        insert_chapter(&db, &ch_id, &novel_id, 0, chapter_status::NO_TRANSLATE).await;

        // s0=failed, s1=translated, s2=no_translate
        let s0 = uid("s");
        let s1 = uid("s");
        let s2 = uid("s");
        insert_section(&db, &s0, &ch_id, &novel_id, 0, chapter_section_status::FAILED).await;
        insert_section(&db, &s1, &ch_id, &novel_id, 1, chapter_section_status::TRANSLATED).await;
        insert_section(&db, &s2, &ch_id, &novel_id, 2, chapter_section_status::NO_TRANSLATE).await;

        reset_failed_sections(&db, &novel_id).await.unwrap();

        assert_eq!(section_status(&db, &s0).await, chapter_section_status::NO_TRANSLATE);
        assert_eq!(section_status(&db, &s1).await, chapter_section_status::TRANSLATED);
        assert_eq!(section_status(&db, &s2).await, chapter_section_status::NO_TRANSLATE);
    }

    #[tokio::test]
    async fn all_chapters_settled_correct() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;
        let c0 = uid("ch");
        let c1 = uid("ch");
        insert_chapter(&db, &c0, &novel_id, 0, chapter_status::TRANSLATED).await;
        insert_chapter(&db, &c1, &novel_id, 1, chapter_status::TRANSLATING).await;

        // 还有 translating 章 → 未 settled
        assert!(!all_chapters_settled(&db, &novel_id).await.unwrap());

        // 把 c1 推进到 translated → 全部 settled
        chapters::Entity::update_many()
            .col_expr(
                chapters::Column::TranslationStatus,
                Expr::value(chapter_status::TRANSLATED),
            )
            .filter(chapters::Column::Id.eq(c1.clone()))
            .exec(&db)
            .await
            .unwrap();
        assert!(all_chapters_settled(&db, &novel_id).await.unwrap());
    }

    #[tokio::test]
    async fn mark_job_done_sets_status() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        let now = chrono::Utc::now().timestamp();
        insert_novel(&db, &novel_id).await;

        // 插一条 premium job（状态=translating）
        let job_id = uid("j");
        translation_jobs::ActiveModel {
            id: Set(job_id.clone()),
            user_id: Set("u".into()),
            novel_id: Set(novel_id.clone()),
            status: Set(premium_job_status::TRANSLATING.into()),
            created_at: Set(now),
            updated_at: Set(now),
            job_kind: Set("premium".into()),
            checkpoint_json: Set("[]".into()),
        }
        .insert(&db)
        .await
        .unwrap();

        mark_job_done(&db, &novel_id).await.unwrap();

        let job = translation_jobs::Entity::find_by_id(job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.status, premium_job_status::DONE);
    }
}
