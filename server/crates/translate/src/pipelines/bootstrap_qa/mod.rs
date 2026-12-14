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
use common::constants::{
    chapter_kind, chapter_section_status, chapter_status, premium_job_status,
};
use common::error::AppResult;
use crate::llm_client::LlmClient;
use crate::pipeline::{AnalysisTerm, PipelineRunContext, PipelineRunOptions, TranslationPipeline};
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
            // 0. 惰性初始化待翻译 story 章的块级 chapter_sections（必须在 reset_failed_sections 与 bootstrap 之前）
            ensure_story_chapter_sections(&ctx.db, &ctx.novel_id).await?;

            // 1. failed 策略
            if ctx.options.retry_failed {
                reset_failed_sections(&ctx.db, &ctx.novel_id).await?;
            }

            // 同步初始 block 级进度到 translation_jobs（按 target_chapters 过滤；若 job_id 不在表中为安全 no-op）
            sync_novel_job_progress(
                &ctx.db,
                &ctx.novel_id,
                &ctx.job_id,
                ctx.options.target_chapters.as_deref(),
            )
            .await?;

            // 2. bootstrap：总调 do_bootstrap，按 checkpoint.bootstrap_completed 幂等跳过已完成
            let node = BootStrapNode::new(
                ctx.db.clone(),
                Arc::clone(&ctx.llm_client),
                Arc::clone(&ctx.config),
            );
            let job = node.get_or_create_job(&ctx.novel_id).await?;
            // 已经被取消的任务不再改阶段
            if !ctx.cancel.is_cancelled() {
                crate::contract::set_job_status(&ctx.db, &ctx.job_id, premium_job_status::BOOTSRAP)
                    .await?;
            }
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
            // 本次运行的任务进入翻译阶段（Bootstrap 断点可能记在更早的那条任务行上）
            crate::contract::set_job_status(&ctx.db, &ctx.job_id, premium_job_status::TRANSLATING)
                .await?;

            // 3. 翻译续跑（支持 target_chapters 切片过滤，每章完成后同步进度）
            let orch = Orchestrator::new(
                ctx.db.clone(),
                Arc::clone(&ctx.llm_client),
                Arc::clone(&ctx.config),
            );
            orch.resume_selected_chapters_with_job(
                &ctx.novel_id,
                ctx.options.target_chapters.as_deref(),
                Some(&ctx.job_id),
                ctx.cancel.clone(),
            )
            .await?;

            // 结束前再同步一次最终进度（含已跳过/取消前落库的块）
            sync_novel_job_progress(
                &ctx.db,
                &ctx.novel_id,
                &ctx.job_id,
                ctx.options.target_chapters.as_deref(),
            )
            .await?;

            // 4. 未取消且全部 story 章节 settled（无 no_translate/translating/premium_translate_running）时标当前 job 为 done
            if !ctx.cancel.is_cancelled() && all_chapters_settled(&ctx.db, &ctx.novel_id).await? {
                crate::contract::mark_job_done(&ctx.db, &ctx.novel_id, &ctx.job_id).await?;
            }
            Ok(())
        }
        .instrument(span)
        .await
    }

    fn supports_analysis(&self) -> bool {
        true
    }

    async fn analysis_terms(
        &self,
        db: &DatabaseConnection,
        novel_id: &str,
    ) -> AppResult<Vec<AnalysisTerm>> {
        use common::constants::{glossary_origin, glossary_scope_type, glossary_status};
        use common::entities::glossary_entries;
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

        // Bootstrap 写进公共术语表的本小说条目有三种：术语行，以及把文风提示、角色信息整段塞在
        // prompt_hint 里的伪条目。后两种没有原文，不是术语，不交给术语表界面。
        let rows = glossary_entries::Entity::find()
            .filter(glossary_entries::Column::ScopeType.eq(glossary_scope_type::NOVEL))
            .filter(glossary_entries::Column::ScopeId.eq(novel_id))
            .filter(glossary_entries::Column::Origin.is_in([
                glossary_origin::BOOTSTRAP_AGENT,
                glossary_origin::REVIEW_AGENT,
            ]))
            .filter(
                glossary_entries::Column::Status
                    .is_not_in([glossary_status::REJECTED, glossary_status::SUPERSEDED]),
            )
            .order_by_desc(glossary_entries::Column::Priority)
            .all(db)
            .await?;
        Ok(rows
            .into_iter()
            .filter(|row| {
                row.source_term
                    .as_deref()
                    .is_some_and(|term| !term.trim().is_empty())
            })
            .map(|row| AnalysisTerm {
                source: row.source_term.unwrap_or_default().trim().to_owned(),
                target: row.target_term.unwrap_or_default().trim().to_owned(),
                note: row
                    .prompt_hint
                    .or(row.description)
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
            })
            .collect())
    }

    async fn clear_translation_state(
        &self,
        db: &DatabaseConnection,
        novel_id: &str,
    ) -> AppResult<()> {
        use common::entities::chapter_sections;
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

        // chapter_sections 是本流水线私有的块级中间态；删掉后下次运行按需重建。
        // 任务行里的 Bootstrap 断点不动：预分析结果继续复用。
        chapter_sections::Entity::delete_many()
            .filter(chapter_sections::Column::NovelId.eq(novel_id))
            .exec(db)
            .await?;
        Ok(())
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

/// 惰性初始化某小说所有待翻译 `story` 章节的块级 `chapter_sections`（幂等且并发安全）。
///
/// 仅处理 `chapter_kind == "story"`、`translation_status != "skipped"` 且 `translation_status != "translated"`、
/// 尚未建 section 的章节：按 `ChapterTranslationInput::iter_blocks()` 以 1 `TranslatableBlock` = 1 `chapter_section`
/// 写入 `section_idx = block_idx` 及来自 `doc.block_plain_offsets()` 的精确 scalar 区间。
///
/// 并发安全：SQLite WAL 下 `db.begin()` 为 `DEFERRED` 事务；先对目标 chapter 行做幂等写锁获取
/// `RESERVED` 锁，再重查 `existing_in_txn`，避免两个并发调用同时先读后写触发 `SQLITE_BUSY_SNAPSHOT`。
pub async fn ensure_story_chapter_sections(
    db: &DatabaseConnection,
    novel_id: &str,
) -> AppResult<()> {
    use crate::contract::{
        ChapterTranslationInput, load_pending_story_chapters, resolve_chapter_source_doc,
    };
    use common::entities::{chapter_sections as S, chapters as C};
    use sea_orm::sea_query::Expr;
    use sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter,
        TransactionTrait,
    };

    let chapters = load_pending_story_chapters(db, novel_id).await?;

    for ch in chapters {
        let existing_count = S::Entity::find()
            .filter(S::Column::ChapterId.eq(&ch.id))
            .count(db)
            .await?;
        if existing_count > 0 {
            continue;
        }

        let doc = resolve_chapter_source_doc(&ch)?;
        let offsets = doc.block_plain_offsets();
        let chapter_idx = usize::try_from(ch.chapter_idx).unwrap_or(0);
        let input = ChapterTranslationInput::from_doc(&ch.id, chapter_idx, ch.title.clone(), &doc);
        let blocks: Vec<_> = input.iter_blocks().collect();
        if blocks.is_empty() {
            continue;
        }

        let txn = db.begin().await?;
        // 在任何读取前先通过幂等 UPDATE 升级为 SQLite RESERVED 写锁，避免并发 WAL 读后写触发 SQLITE_BUSY_SNAPSHOT
        C::Entity::update_many()
            .col_expr(
                C::Column::ChapterKind,
                Expr::col(C::Column::ChapterKind).into(),
            )
            .filter(C::Column::Id.eq(&ch.id))
            .exec(&txn)
            .await?;

        let existing_in_txn = S::Entity::find()
            .filter(S::Column::ChapterId.eq(&ch.id))
            .count(&txn)
            .await?;
        if existing_in_txn > 0 {
            txn.rollback().await?;
            continue;
        }

        let now = chrono::Utc::now().timestamp();
        for b in blocks {
            let (start, end) = offsets
                .get(&b.block_idx)
                .map(|(s, e, _)| (*s, *e))
                .unwrap_or((0, 0));
            let am = S::ActiveModel {
                id: Set(common::utils::uuid::new_section_id()),
                chapter_id: Set(ch.id.clone()),
                novel_id: Set(ch.novel_id.clone()),
                section_idx: Set(i64::from(b.block_idx)),
                source_text_scalar_start: Set(i64::try_from(start).unwrap_or(i64::MAX)),
                source_text_scalar_end: Set(i64::try_from(end).unwrap_or(i64::MAX)),
                source_text: Set(b.text.clone()),
                source_text_scalar_count: Set(
                    i64::try_from(end.saturating_sub(start)).unwrap_or(i64::MAX),
                ),
                status: Set("active".to_string()),
                translation_text: Set(String::new()),
                translation_status: Set(chapter_section_status::NO_TRANSLATE.into()),
                created_at: Set(now),
            };
            am.insert(&txn).await?;
        }
        txn.commit().await?;
    }

    Ok(())
}

/// 将 novel 当前（仅限非 `skipped` 的 `story` 章节；若指定 `target_chapters` 则按章节索引过滤）
/// 的 block 级翻译进度同步到 `translation_jobs`（若 job_id 不存在则安全 no-op）。
pub(crate) async fn sync_novel_job_progress(
    db: &DatabaseConnection,
    novel_id: &str,
    job_id: &str,
    target_chapters: Option<&[usize]>,
) -> AppResult<()> {
    use common::entities::{chapter_sections as S, chapters as C};
    use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect};

    let chapter_rows: Vec<(String, i64)> = C::Entity::find()
        .filter(C::Column::NovelId.eq(novel_id))
        .filter(C::Column::ChapterKind.eq(chapter_kind::STORY))
        .filter(C::Column::TranslationStatus.ne(chapter_status::SKIPPED))
        .select_only()
        .column(C::Column::Id)
        .column(C::Column::ChapterIdx)
        .into_tuple::<(String, i64)>()
        .all(db)
        .await?;

    let chapter_ids: Vec<String> = chapter_rows
        .into_iter()
        .filter(|(_, idx)| match target_chapters {
            Some(allowed) => usize::try_from(*idx)
                .ok()
                .is_some_and(|u| allowed.contains(&u)),
            None => true,
        })
        .map(|(id, _)| id)
        .collect();

    let (translated, total) = if chapter_ids.is_empty() {
        (0u64, 0u64)
    } else {
        let total = S::Entity::find()
            .filter(S::Column::ChapterId.is_in(chapter_ids.clone()))
            .count(db)
            .await?;
        let translated = S::Entity::find()
            .filter(S::Column::ChapterId.is_in(chapter_ids))
            .filter(S::Column::TranslationStatus.eq(chapter_section_status::TRANSLATED))
            .count(db)
            .await?;
        (translated, total)
    };

    crate::contract::report_job_progress(
        db,
        job_id,
        i64::try_from(translated).unwrap_or(i64::MAX),
        i64::try_from(total).unwrap_or(i64::MAX),
        "block",
    )
    .await
}

/// 把指定 novel 下所有 failed section 重置为 no_translate，
/// 并同步把对应含 failed section 且处于 `qa_failed` 状态的父章节重置回 `no_translate`，
/// 便于续跑时重试且让 `all_chapters_settled` 准确反映待重试状态。
async fn reset_failed_sections(db: &DatabaseConnection, novel_id: &str) -> AppResult<()> {
    use common::entities::{chapter_sections as S, chapters as C};
    use sea_orm::sea_query::Expr;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
    use std::collections::HashSet;

    let affected_chapter_ids: Vec<String> = S::Entity::find()
        .filter(S::Column::NovelId.eq(novel_id))
        .filter(S::Column::TranslationStatus.eq(chapter_section_status::FAILED))
        .select_only()
        .column(S::Column::ChapterId)
        .into_tuple::<(String,)>()
        .all(db)
        .await?
        .into_iter()
        .map(|(cid,)| cid)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    S::Entity::update_many()
        .col_expr(
            S::Column::TranslationStatus,
            Expr::value(chapter_section_status::NO_TRANSLATE),
        )
        .filter(S::Column::NovelId.eq(novel_id))
        .filter(S::Column::TranslationStatus.eq(chapter_section_status::FAILED))
        .exec(db)
        .await?;

    if !affected_chapter_ids.is_empty() {
        C::Entity::update_many()
            .col_expr(
                C::Column::TranslationStatus,
                Expr::value(chapter_status::NO_TRANSLATE),
            )
            .filter(C::Column::Id.is_in(affected_chapter_ids))
            .filter(C::Column::TranslationStatus.eq(chapter_status::QA_FAILED))
            .exec(db)
            .await?;
    }
    Ok(())
}

/// 全部 `story` 章节是否都已 settled（无 no_translate / translating / premium_translate_running；
/// `skipped` / 非 `story` 章节不阻塞结算）。
async fn all_chapters_settled(db: &DatabaseConnection, novel_id: &str) -> AppResult<bool> {
    use common::entities::chapters as C;
    use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
    let unsettled = C::Entity::find()
        .filter(C::Column::NovelId.eq(novel_id))
        .filter(C::Column::ChapterKind.eq(chapter_kind::STORY))
        .filter(C::Column::TranslationStatus.is_in(vec![
            chapter_status::NO_TRANSLATE.to_string(),
            chapter_status::TRANSLATING.to_string(),
            chapter_status::PREMIUM_TRANSLATE_RUNNING.to_string(),
        ]))
        .count(db)
        .await?;
    Ok(unsettled == 0)
}

/// 把 novel 下未处于 cancelled/failed 的 premium job 标记为 done
#[cfg_attr(not(test), allow(dead_code))]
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
        .filter(J::Column::Status.is_not_in([
            premium_job_status::CANCELLED,
            premium_job_status::FAILED,
        ]))
        .exec(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod resume_helpers_tests {
    use crate::test_support::setup_test_db;
    use super::{
        all_chapters_settled, ensure_story_chapter_sections, mark_job_done, reset_failed_sections,
        sync_novel_job_progress,
    };
    use common::constants::{chapter_kind, chapter_section_status, chapter_status, premium_job_status};
    use common::doc_ir::{
        ChapterDocument, ChapterKind, DocBlock, IllustrationLayout, SceneBreakStyle,
        strip_micro_markup,
    };
    use common::entities::{chapter_sections, chapters, novels, translation_jobs};
    use common::splitter::slice_by_scalar_range;
    use sea_orm::{
        ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, ActiveValue::Set,
        sea_query::Expr,
    };
    use std::collections::BTreeMap;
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
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set("".into()),
            normalized_text: Set("".into()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(0),
            summary: Set(None),
            translation_text: Set("".into()),
            translation_doc_json: Set(String::new()),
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
            pipeline_name: Set("bootstrap_qa".into()),
            mode: Set("translate".into()),
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("block".into()),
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

    #[tokio::test]
    async fn ensure_story_chapter_sections_populates_blocks_and_skips_illustration() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;

        let illus_doc = ChapterDocument::new(
            ChapterKind::Illustration,
            vec![DocBlock::Illustration {
                idx: 0,
                asset: "cover.jpg".into(),
                width: Some(800),
                height: Some(1200),
                layout: IllustrationLayout::FullPage,
                caption: None,
            }],
            BTreeMap::new(),
        );
        let meta_doc = ChapterDocument::new(
            ChapterKind::Meta,
            vec![DocBlock::Paragraph {
                idx: 0,
                text: "奥付 2026年刊".into(),
                quote_group: None,
            }],
            BTreeMap::new(),
        );
        let story_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "第一章 <em>开幕</em>".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "「<ruby>超電磁砲<rt>レールガン</rt></ruby>」を放つ。".into(),
                    quote_group: None,
                },
                DocBlock::SceneBreak {
                    idx: 2,
                    style: SceneBreakStyle::Ornament,
                },
                DocBlock::Illustration {
                    idx: 3,
                    asset: "fig1.jpg".into(),
                    width: Some(800),
                    height: Some(600),
                    layout: IllustrationLayout::FullPage,
                    caption: None,
                },
                DocBlock::Illustration {
                    idx: 4,
                    asset: "fig2.jpg".into(),
                    width: Some(800),
                    height: Some(600),
                    layout: IllustrationLayout::Block,
                    caption: Some("<em>挿絵</em>说明".into()),
                },
                DocBlock::Paragraph {
                    idx: 5,
                    text: "普通的第二段。".into(),
                    quote_group: Some(1),
                },
            ],
            BTreeMap::new(),
        );
        let story_plain = story_doc.to_plain_text();

        let ch_illus = uid("ch");
        let ch_meta = uid("ch");
        let ch_story = uid("ch");
        let ch_story_skipped = uid("ch");

        for (id, idx, kind, status, doc, plain) in [
            (
                &ch_illus,
                0,
                chapter_kind::ILLUSTRATION,
                chapter_status::SKIPPED,
                &illus_doc,
                illus_doc.to_plain_text(),
            ),
            (
                &ch_meta,
                1,
                chapter_kind::META,
                chapter_status::SKIPPED,
                &meta_doc,
                meta_doc.to_plain_text(),
            ),
            (
                &ch_story,
                2,
                chapter_kind::STORY,
                chapter_status::NO_TRANSLATE,
                &story_doc,
                story_plain.clone(),
            ),
            (
                &ch_story_skipped,
                3,
                chapter_kind::STORY,
                chapter_status::SKIPPED,
                &story_doc,
                story_plain.clone(),
            ),
        ] {
            chapters::ActiveModel {
                id: Set(id.clone()),
                novel_id: Set(novel_id.clone()),
                chapter_idx: Set(idx),
                title: Set(Some(format!("ch{idx}"))),
                translated_title: Set(None),
                chapter_kind: Set(kind.into()),
                source_text: Set(plain.clone()),
                normalized_text: Set(plain.clone()),
                source_doc_json: Set(serde_json::to_string(doc).unwrap()),
                source_text_scalar_count: Set(plain.chars().count() as i64),
                summary: Set(None),
                translation_text: Set(String::new()),
                translation_doc_json: Set(String::new()),
                translation_status: Set(status.into()),
            }
            .insert(&db)
            .await
            .unwrap();
        }

        ensure_story_chapter_sections(&db, &novel_id)
            .await
            .expect("first ensure_story_chapter_sections");

        // Illustration / Meta / skipped story chapters must have 0 sections
        for skipped_id in [&ch_illus, &ch_meta, &ch_story_skipped] {
            let rows = chapter_sections::Entity::find()
                .filter(chapter_sections::Column::ChapterId.eq(skipped_id.as_str()))
                .all(&db)
                .await
                .unwrap();
            assert!(
                rows.is_empty(),
                "skipped/non-story chapter {skipped_id} should have 0 sections"
            );
        }

        // Story chapter should have 1 section per TranslatableBlock: [0, 1, 4, 5]
        let story_rows = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(&ch_story))
            .order_by_asc(chapter_sections::Column::SectionIdx)
            .all(&db)
            .await
            .unwrap();
        let indices: Vec<i64> = story_rows.iter().map(|s| s.section_idx).collect();
        assert_eq!(indices, vec![0, 1, 4, 5]);

        let expected_texts = [
            "第一章 <em>开幕</em>",
            "「<ruby>超電磁砲<rt>レールガン</rt></ruby>」を放つ。",
            "<em>挿絵</em>说明",
            "普通的第二段。",
        ];
        for (sec, expected_text) in story_rows.iter().zip(expected_texts.iter()) {
            assert_eq!(sec.source_text, *expected_text);
            let expected_plain = strip_micro_markup(expected_text);
            assert_eq!(
                sec.source_text_scalar_count,
                sec.source_text_scalar_end - sec.source_text_scalar_start
            );
            assert_eq!(
                sec.source_text_scalar_count,
                expected_plain.chars().count() as i64
            );
            assert_eq!(sec.status, "active");
            assert_eq!(sec.translation_text, "");
            assert_eq!(sec.translation_status, chapter_section_status::NO_TRANSLATE);
            let sliced = slice_by_scalar_range(
                &story_plain,
                sec.source_text_scalar_start as usize,
                sec.source_text_scalar_end as usize,
            );
            assert_eq!(sliced, expected_plain);
        }

        let first_ids: Vec<String> = story_rows.iter().map(|s| s.id.clone()).collect();

        // Calling a second time must be idempotent (0 duplicate rows)
        ensure_story_chapter_sections(&db, &novel_id)
            .await
            .expect("second ensure_story_chapter_sections");
        let story_rows_after = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(&ch_story))
            .order_by_asc(chapter_sections::Column::SectionIdx)
            .all(&db)
            .await
            .unwrap();
        let second_ids: Vec<String> = story_rows_after.iter().map(|s| s.id.clone()).collect();
        assert_eq!(second_ids, first_ids, "second call must not insert duplicate sections");
    }

    #[tokio::test]
    async fn all_chapters_settled_treats_skipped_chapters_as_settled() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;

        let c_illus = uid("ch");
        let c_meta = uid("ch");
        let c_story_done = uid("ch");
        let c_story_qa_failed = uid("ch");

        for (id, idx, kind, status) in [
            (&c_illus, 0, chapter_kind::ILLUSTRATION, chapter_status::SKIPPED),
            (&c_meta, 1, chapter_kind::META, chapter_status::SKIPPED),
            (&c_story_done, 2, chapter_kind::STORY, chapter_status::TRANSLATED),
            (&c_story_qa_failed, 3, chapter_kind::STORY, chapter_status::QA_FAILED),
        ] {
            chapters::ActiveModel {
                id: Set(id.clone()),
                novel_id: Set(novel_id.clone()),
                chapter_idx: Set(idx),
                title: Set(Some("t".into())),
                translated_title: Set(None),
                chapter_kind: Set(kind.into()),
                source_text: Set(String::new()),
                normalized_text: Set(String::new()),
                source_doc_json: Set(String::new()),
                source_text_scalar_count: Set(0),
                summary: Set(None),
                translation_text: Set(String::new()),
                translation_doc_json: Set(String::new()),
                translation_status: Set(status.into()),
            }
            .insert(&db)
            .await
            .unwrap();
        }

        // Skipped illustration/meta + translated/qa_failed story → settled
        assert!(all_chapters_settled(&db, &novel_id).await.unwrap());

        // Adding a story chapter stuck in premium_translate_running → unsettled
        let c_running = uid("ch");
        insert_chapter(
            &db,
            &c_running,
            &novel_id,
            4,
            chapter_status::PREMIUM_TRANSLATE_RUNNING,
        )
        .await;
        assert!(
            !all_chapters_settled(&db, &novel_id).await.unwrap(),
            "premium_translate_running story chapter must block settlement"
        );

        // Moving it to skipped → settled again
        chapters::Entity::update_many()
            .col_expr(
                chapters::Column::TranslationStatus,
                Expr::value(chapter_status::SKIPPED),
            )
            .filter(chapters::Column::Id.eq(&c_running))
            .exec(&db)
            .await
            .unwrap();
        assert!(all_chapters_settled(&db, &novel_id).await.unwrap());
    }

    #[tokio::test]
    async fn sync_novel_job_progress_updates_translation_job_blocks() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        let now = chrono::Utc::now().timestamp();
        insert_novel(&db, &novel_id).await;

        let job_id = uid("j");
        translation_jobs::ActiveModel {
            id: Set(job_id.clone()),
            user_id: Set("u".into()),
            novel_id: Set(novel_id.clone()),
            status: Set(premium_job_status::TRANSLATING.into()),
            created_at: Set(now),
            updated_at: Set(now),
            job_kind: Set("premium".into()),
            checkpoint_json: Set(String::new()),
            pipeline_name: Set("bootstrap_qa".into()),
            mode: Set("translate".into()),
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("chapter".into()),
        }
        .insert(&db)
        .await
        .unwrap();

        let ch_id = uid("ch");
        insert_chapter(&db, &ch_id, &novel_id, 0, chapter_status::TRANSLATING).await;
        insert_section(&db, &uid("s"), &ch_id, &novel_id, 0, chapter_section_status::TRANSLATED).await;
        insert_section(&db, &uid("s"), &ch_id, &novel_id, 1, chapter_section_status::NO_TRANSLATE).await;
        insert_section(&db, &uid("s"), &ch_id, &novel_id, 2, chapter_section_status::FAILED).await;

        sync_novel_job_progress(&db, &novel_id, &job_id, None)
            .await
            .expect("sync progress");

        let job = translation_jobs::Entity::find_by_id(&job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.progress_done, 1);
        assert_eq!(job.progress_total, 3);
        assert_eq!(job.progress_unit, "block");

        // Add a second story chapter (idx=1) and a skipped illustration chapter (idx=2) with legacy sections
        let ch1 = uid("ch");
        insert_chapter(&db, &ch1, &novel_id, 1, chapter_status::TRANSLATING).await;
        insert_section(&db, &uid("s"), &ch1, &novel_id, 0, chapter_section_status::TRANSLATED).await;
        insert_section(&db, &uid("s"), &ch1, &novel_id, 1, chapter_section_status::TRANSLATED).await;

        let ch_skip = uid("ch");
        chapters::ActiveModel {
            id: Set(ch_skip.clone()),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(2),
            title: Set(Some("illus".into())),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::ILLUSTRATION.into()),
            source_text: Set(String::new()),
            normalized_text: Set(String::new()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(0),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::SKIPPED.into()),
        }
        .insert(&db)
        .await
        .unwrap();
        // Legacy section on a skipped/illustration chapter must be ignored
        insert_section(
            &db,
            &uid("s"),
            &ch_skip,
            &novel_id,
            0,
            chapter_section_status::NO_TRANSLATE,
        )
        .await;

        // Full novel (None): ch0 (1/3) + ch1 (2/2) = 3/5 (ignoring ch_skip's legacy section)
        sync_novel_job_progress(&db, &novel_id, &job_id, None)
            .await
            .expect("sync full novel");
        let job = translation_jobs::Entity::find_by_id(&job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.progress_done, 3);
        assert_eq!(job.progress_total, 5);

        // Scoped to target_chapters = Some(&[1]): only ch1 (2/2)
        sync_novel_job_progress(&db, &novel_id, &job_id, Some(&[1]))
            .await
            .expect("sync targeted chapter");
        let job = translation_jobs::Entity::find_by_id(&job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.progress_done, 2);
        assert_eq!(job.progress_total, 2);

        // Scoped to non-matching chapter indices: 0/0
        sync_novel_job_progress(&db, &novel_id, &job_id, Some(&[99]))
            .await
            .expect("sync empty target set");
        let job = translation_jobs::Entity::find_by_id(&job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.progress_done, 0);
        assert_eq!(job.progress_total, 0);

        // Nonexistent job_id is a safe no-op
        sync_novel_job_progress(&db, &novel_id, "nonexistent_job_id", None)
            .await
            .expect("missing job_id should be a safe no-op");
    }

    #[tokio::test]
    async fn ensure_story_chapter_sections_is_concurrent_safe_and_excludes_translated() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;

        let story_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "第一章".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "正文第一段。".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "正文第二段。".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        let plain = story_doc.to_plain_text();
        let doc_json = serde_json::to_string(&story_doc).unwrap();

        let ch_pending = uid("ch");
        let ch_already_translated = uid("ch");
        for (cid, idx, status) in [
            (&ch_pending, 0i64, chapter_status::NO_TRANSLATE),
            (&ch_already_translated, 1i64, chapter_status::TRANSLATED),
        ] {
            chapters::ActiveModel {
                id: Set(cid.clone()),
                novel_id: Set(novel_id.clone()),
                chapter_idx: Set(idx),
                title: Set(Some(format!("ch{idx}"))),
                translated_title: Set(None),
                chapter_kind: Set(chapter_kind::STORY.into()),
                source_text: Set(plain.clone()),
                normalized_text: Set(plain.clone()),
                source_doc_json: Set(doc_json.clone()),
                source_text_scalar_count: Set(plain.chars().count() as i64),
                summary: Set(None),
                translation_text: Set(String::new()),
                translation_doc_json: Set(String::new()),
                translation_status: Set(status.into()),
            }
            .insert(&db)
            .await
            .unwrap();
        }

        // Concurrent calls on SQLite WAL pool must both succeed with zero SQLITE_BUSY_SNAPSHOT
        // and zero duplicate sections.
        let (r1, r2, r3, r4) = tokio::join!(
            ensure_story_chapter_sections(&db, &novel_id),
            ensure_story_chapter_sections(&db, &novel_id),
            ensure_story_chapter_sections(&db, &novel_id),
            ensure_story_chapter_sections(&db, &novel_id),
        );
        r1.expect("concurrent ensure #1");
        r2.expect("concurrent ensure #2");
        r3.expect("concurrent ensure #3");
        r4.expect("concurrent ensure #4");

        let pending_sections = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(&ch_pending))
            .order_by_asc(chapter_sections::Column::SectionIdx)
            .all(&db)
            .await
            .unwrap();
        let indices: Vec<i64> = pending_sections.iter().map(|s| s.section_idx).collect();
        assert_eq!(indices, vec![0, 1, 2], "concurrent init must produce zero duplicates");

        let translated_sections = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(&ch_already_translated))
            .all(&db)
            .await
            .unwrap();
        assert!(
            translated_sections.is_empty(),
            "already-translated story chapter must not get spurious no_translate sections"
        );
    }

    #[tokio::test]
    async fn reset_failed_sections_also_resets_qa_failed_parent_chapters() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;

        let ch_qa_failed = uid("ch");
        let ch_qa_no_failed_sec = uid("ch");
        let ch_translating = uid("ch");
        insert_chapter(&db, &ch_qa_failed, &novel_id, 0, chapter_status::QA_FAILED).await;
        insert_chapter(&db, &ch_qa_no_failed_sec, &novel_id, 1, chapter_status::QA_FAILED).await;
        insert_chapter(&db, &ch_translating, &novel_id, 2, chapter_status::TRANSLATING).await;

        let s_fail_1 = uid("s");
        let s_ok_1 = uid("s");
        let s_ok_2 = uid("s");
        let s_fail_3 = uid("s");
        insert_section(&db, &s_fail_1, &ch_qa_failed, &novel_id, 0, chapter_section_status::FAILED).await;
        insert_section(&db, &s_ok_1, &ch_qa_failed, &novel_id, 1, chapter_section_status::TRANSLATED).await;
        insert_section(&db, &s_ok_2, &ch_qa_no_failed_sec, &novel_id, 0, chapter_section_status::TRANSLATED).await;
        insert_section(&db, &s_fail_3, &ch_translating, &novel_id, 0, chapter_section_status::FAILED).await;

        reset_failed_sections(&db, &novel_id).await.unwrap();

        assert_eq!(section_status(&db, &s_fail_1).await, chapter_section_status::NO_TRANSLATE);
        assert_eq!(section_status(&db, &s_ok_1).await, chapter_section_status::TRANSLATED);
        assert_eq!(section_status(&db, &s_fail_3).await, chapter_section_status::NO_TRANSLATE);

        let status_of = |cid: String| {
            let db = db.clone();
            async move {
                chapters::Entity::find_by_id(cid)
                    .one(&db)
                    .await
                    .unwrap()
                    .unwrap()
                    .translation_status
            }
        };
        assert_eq!(
            status_of(ch_qa_failed).await,
            chapter_status::NO_TRANSLATE,
            "qa_failed chapter with failed sections should reset to no_translate"
        );
        assert_eq!(
            status_of(ch_qa_no_failed_sec).await,
            chapter_status::QA_FAILED,
            "qa_failed chapter without failed sections should stay unchanged"
        );
        assert_eq!(
            status_of(ch_translating).await,
            chapter_status::TRANSLATING,
            "translating chapter should stay translating"
        );
        assert!(
            !all_chapters_settled(&db, &novel_id).await.unwrap(),
            "novel with reset failed chapters must not be settled"
        );
    }

    #[tokio::test]
    async fn cancelled_pipeline_run_and_mark_job_done_preserve_cancelled_status() {
        use crate::test_support::dummy_llm_and_config;
        use super::BootstrapQaPipeline;
        use crate::pipeline::{PipelineRunContext, PipelineRunOptions, TranslationPipeline};
        use crate::pipelines::bootstrap_qa::bootstrap::CheckpointState;
        use tokio_util::sync::CancellationToken;

        let db = setup_test_db().await;
        let novel_id = uid("n");
        let now = chrono::Utc::now().timestamp();
        insert_novel(&db, &novel_id).await;

        // Already-settled chapter so all_chapters_settled == true
        let ch_id = uid("ch");
        insert_chapter(&db, &ch_id, &novel_id, 0, chapter_status::TRANSLATED).await;

        let completed_ck = serde_json::to_string(&CheckpointState {
            bootstrap_completed: true,
            ..Default::default()
        })
        .unwrap();

        let job_cancelled = uid("j");
        let job_failed = uid("j");
        let job_active = uid("j");
        for (jid, status) in [
            (&job_cancelled, premium_job_status::CANCELLED),
            (&job_failed, premium_job_status::FAILED),
            (&job_active, premium_job_status::TRANSLATING),
        ] {
            translation_jobs::ActiveModel {
                id: Set(jid.clone()),
                user_id: Set("u".into()),
                novel_id: Set(novel_id.clone()),
                status: Set(status.into()),
                created_at: Set(now),
                updated_at: Set(now),
                job_kind: Set("premium".into()),
                checkpoint_json: Set(completed_ck.clone()),
                pipeline_name: Set("bootstrap_qa".into()),
                mode: Set("translate".into()),
                progress_total: Set(0),
                progress_done: Set(0),
                progress_unit: Set("block".into()),
            }
            .insert(&db)
            .await
            .unwrap();
        }

        let (llm_client, config) = dummy_llm_and_config();

        // Case 1: cancelled token on active job must NOT mark it done even when chapters are settled
        let cancel = CancellationToken::new();
        cancel.cancel();
        let ctx_cancelled = PipelineRunContext {
            db: db.clone(),
            config: std::sync::Arc::clone(&config),
            llm_client: std::sync::Arc::clone(&llm_client),
            novel_id: novel_id.clone(),
            job_id: job_active.clone(),
            options: PipelineRunOptions::default(),
            cancel,
        };
        BootstrapQaPipeline
            .run(&ctx_cancelled)
            .await
            .expect("cancelled pipeline run");
        let active_after_cancel = translation_jobs::Entity::find_by_id(&job_active)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(active_after_cancel.status, premium_job_status::TRANSLATING);

        // Case 2: uncancelled run targeting a DB-cancelled job (HTTP cancel race) must preserve CANCELLED
        let ctx_race = PipelineRunContext {
            db: db.clone(),
            config: std::sync::Arc::clone(&config),
            llm_client: std::sync::Arc::clone(&llm_client),
            novel_id: novel_id.clone(),
            job_id: job_cancelled.clone(),
            options: PipelineRunOptions::default(),
            cancel: CancellationToken::new(),
        };
        BootstrapQaPipeline
            .run(&ctx_race)
            .await
            .expect("race run on cancelled job");
        let cancelled_after_race = translation_jobs::Entity::find_by_id(&job_cancelled)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cancelled_after_race.status, premium_job_status::CANCELLED);

        // Case 3: uncancelled run on active job marks ONLY job_active done; historical cancelled/failed untouched
        let ctx_ok = PipelineRunContext {
            db: db.clone(),
            config,
            llm_client,
            novel_id: novel_id.clone(),
            job_id: job_active.clone(),
            options: PipelineRunOptions::default(),
            cancel: CancellationToken::new(),
        };
        BootstrapQaPipeline
            .run(&ctx_ok)
            .await
            .expect("normal run on active job");

        let status_of = |jid: String| {
            let db = db.clone();
            async move {
                translation_jobs::Entity::find_by_id(jid)
                    .one(&db)
                    .await
                    .unwrap()
                    .unwrap()
                    .status
            }
        };
        assert_eq!(status_of(job_active).await, premium_job_status::DONE);
        assert_eq!(status_of(job_cancelled.clone()).await, premium_job_status::CANCELLED);
        assert_eq!(status_of(job_failed.clone()).await, premium_job_status::FAILED);

        // Case 4: mark_job_done also preserves CANCELLED / FAILED
        mark_job_done(&db, &novel_id).await.unwrap();
        assert_eq!(status_of(job_cancelled).await, premium_job_status::CANCELLED);
        assert_eq!(status_of(job_failed).await, premium_job_status::FAILED);
    }

    #[tokio::test]
    async fn bootstrap_qa_pipeline_run_lazily_initializes_sections_and_reports_progress() {
        use crate::test_support::dummy_llm_and_config;
        use super::BootstrapQaPipeline;
        use crate::pipeline::{PipelineRunContext, PipelineRunOptions, TranslationPipeline};
        use crate::pipelines::bootstrap_qa::bootstrap::CheckpointState;
        use tokio_util::sync::CancellationToken;

        let db = setup_test_db().await;
        let novel_id = uid("n");
        let job_id = uid("j");
        let now = chrono::Utc::now().timestamp();
        insert_novel(&db, &novel_id).await;

        let completed_ck = CheckpointState {
            bootstrap_completed: true,
            ..Default::default()
        };
        translation_jobs::ActiveModel {
            id: Set(job_id.clone()),
            user_id: Set("u".into()),
            novel_id: Set(novel_id.clone()),
            status: Set(premium_job_status::RUNNING.into()),
            created_at: Set(now),
            updated_at: Set(now),
            job_kind: Set("premium".into()),
            checkpoint_json: Set(serde_json::to_string(&completed_ck).unwrap()),
            pipeline_name: Set("bootstrap_qa".into()),
            mode: Set("translate".into()),
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("chapter".into()),
        }
        .insert(&db)
        .await
        .unwrap();

        let story_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "序章".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "第一段正文。".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        let story_plain = story_doc.to_plain_text();

        let ch_illus = uid("ch");
        let ch_story = uid("ch");
        chapters::ActiveModel {
            id: Set(ch_illus.clone()),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(0),
            title: Set(Some("插画".into())),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::ILLUSTRATION.into()),
            source_text: Set(String::new()),
            normalized_text: Set(String::new()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(0),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::SKIPPED.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        chapters::ActiveModel {
            id: Set(ch_story.clone()),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(1),
            title: Set(Some("序章".into())),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(story_plain.clone()),
            normalized_text: Set(story_plain.clone()),
            source_doc_json: Set(serde_json::to_string(&story_doc).unwrap()),
            source_text_scalar_count: Set(story_plain.chars().count() as i64),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::NO_TRANSLATE.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        let (llm_client, config) = dummy_llm_and_config();
        let ctx = PipelineRunContext {
            db: db.clone(),
            config,
            llm_client,
            novel_id: novel_id.clone(),
            job_id: job_id.clone(),
            options: PipelineRunOptions {
                bootstrap_only: true,
                ..Default::default()
            },
            cancel: CancellationToken::new(),
        };

        BootstrapQaPipeline
            .run(&ctx)
            .await
            .expect("pipeline run with bootstrap_only and completed checkpoint");

        let story_sections = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(&ch_story))
            .order_by_asc(chapter_sections::Column::SectionIdx)
            .all(&db)
            .await
            .unwrap();
        assert_eq!(story_sections.len(), 2);

        let illus_sections = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(&ch_illus))
            .all(&db)
            .await
            .unwrap();
        assert!(illus_sections.is_empty());

        let job = translation_jobs::Entity::find_by_id(&job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.progress_total, 2);
        assert_eq!(job.progress_done, 0);
        assert_eq!(job.progress_unit, "block");
    }
}
