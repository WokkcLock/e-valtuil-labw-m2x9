pub mod agents;
pub mod context;
pub mod orchestrator;
pub mod bootstrap;
pub mod segment;
pub mod types;

use std::sync::Arc;

use async_trait::async_trait;
use sea_orm::DatabaseConnection;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use common::config::Config;
use common::constants::{chapter_section_status, chapter_status, premium_job_status};
use common::error::AppResult;
use crate::llm_client::LlmClient;
use crate::pipeline::{PipelineRunContext, PipelineRunOptions, TranslationPipeline};
use crate::pipelines::bootstrap_qa::bootstrap::BootStrapNode;
use crate::pipelines::bootstrap_qa::orchestrator::Orchestrator;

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

/// 现行精翻流水线的统一契约实现（注册名 `"bootstrap_qa"`）。
///
/// 流程：全书抽样预分析（Bootstrap）→ 逐章按 8k 分段翻译 → 机械 QA + 最多 2 轮 Repair → 章末拼接。
pub struct BootstrapQaPipeline;

#[async_trait]
impl TranslationPipeline for BootstrapQaPipeline {
    fn name(&self) -> &'static str {
        "bootstrap_qa"
    }

    fn description(&self) -> &'static str {
        "现行精翻流水线：全书抽样 Bootstrap + 逐章分段翻译 + 规则 QA/Repair"
    }

    async fn run(&self, ctx: &PipelineRunContext) -> AppResult<()> {
        let span = tracing::info_span!(
            "task",
            task_id = %ctx.job_id,
            pipeline = self.name()
        );
        async move {
            // 1. failed 策略
            if ctx.options.retry_failed {
                reset_failed_sections(&ctx.db, &ctx.novel_id).await?;
            }

            // 2. bootstrap：总调 do_bootstrap，按 checkpoint.bootstrap_completed 幂等跳过已完成
            let node = BootStrapNode::new(
                ctx.db.clone(),
                Arc::clone(&ctx.llm_client),
                Arc::clone(&ctx.config),
            );
            let job = node.get_or_create_job(&ctx.novel_id).await?;
            node.do_bootstrap(&job, &ctx.novel_id, ctx.cancel.clone())
                .await?;

            if ctx.options.bootstrap_only {
                tracing::info!("bootstrap_qa: bootstrap_only requested, stopping after bootstrap");
                return Ok(());
            }

            if ctx.cancel.is_cancelled() {
                tracing::info!("bootstrap_qa: cancelled after bootstrap, exit");
                return Ok(());
            }

            // 3. 翻译续跑（支持 target_chapters 切片过滤）
            let orch = Orchestrator::new(
                ctx.db.clone(),
                Arc::clone(&ctx.llm_client),
                Arc::clone(&ctx.config),
            );
            orch.resume_selected_chapters(
                &ctx.novel_id,
                ctx.options.target_chapters.as_deref(),
                ctx.cancel.clone(),
            )
            .await?;

            // 4. 全部章节 settled（无 no_translate/translating）时标 job 为 done
            if all_chapters_settled(&ctx.db, &ctx.novel_id).await? {
                mark_job_done(&ctx.db, &ctx.novel_id).await?;
            }
            Ok(())
        }
        .instrument(span)
        .await
    }
}

/// 精翻 pipeline 入口（面向 `worker.rs` 的有状态轻量封装，内部直接委托给 [`BootstrapQaPipeline`]）。
pub struct PremiumPipeline {
    db: DatabaseConnection,
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
}

impl PremiumPipeline {
    pub fn new(db: DatabaseConnection, config: Arc<Config>, llm_client: Arc<LlmClient>) -> Self {
        PremiumPipeline { db, config, llm_client }
    }

    /// 统一入口：委托给 [`BootstrapQaPipeline`] 执行全书断点续跑。
    pub async fn resume(
        &self,
        novel_id: &str,
        options: &ResumeOptions,
        cancel: CancellationToken,
        job_id: &str,
    ) -> AppResult<()> {
        let ctx = PipelineRunContext {
            db: self.db.clone(),
            config: Arc::clone(&self.config),
            llm_client: Arc::clone(&self.llm_client),
            novel_id: novel_id.to_string(),
            job_id: job_id.to_string(),
            options: PipelineRunOptions {
                retry_failed: options.retry_failed,
                target_chapters: None,
                bootstrap_only: false,
                params: serde_json::Value::Object(Default::default()),
            },
            cancel,
        };
        BootstrapQaPipeline.run(&ctx).await
    }
}

// ── helpers（free function 形式，便于单测直接构造 db 即可验证）──

/// 把指定 novel 下所有 failed section 重置为 no_translate，便于续跑时重试
async fn reset_failed_sections(db: &DatabaseConnection, novel_id: &str) -> AppResult<()> {
    use common::entities::chapter_sections as S;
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
    use common::entities::chapters as C;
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
    use common::entities::translation_jobs as J;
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
    use common::db;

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
}

#[cfg(test)]
mod test_support_tests {
    use super::test_support::setup_test_db;
    use common::entities::novels;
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
    use common::constants::{chapter_section_status, chapter_status, premium_job_status};
    use common::entities::{chapter_sections, chapters, novels, translation_jobs};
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
