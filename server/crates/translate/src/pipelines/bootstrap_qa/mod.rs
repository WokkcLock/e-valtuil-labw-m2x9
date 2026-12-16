//! `bootstrap_qa`：现行精翻流水线（全书抽样预分析 → 逐章分段翻译 → 规则 QA / Repair）。
//!
//! 产物与进度分开存放：
//! - **预分析产物**（源语言 / 文风 / 角色 / 术语）→ [`product`]，是资产，重译与换流水线都保留；
//! - **译文** → `chapter_translations`（按 `(chapter_id, pipeline_name)`），阅读器据此取书；
//! - **块级中间态** → `chapter_sections`，重译时清掉重建；
//! - **bootstrap 断点** → `translation_jobs.checkpoint_json`（见 [`bootstrap::BootStrapNode`]）。
//!
//! 对外动作：`run` = 整本翻译；`run_action("bootstrap")` = 只跑预分析。术语表只读（来自预分析产物）。

pub mod agents;
pub mod bootstrap;
pub mod context;
pub mod orchestrator;
pub mod params;
pub mod product;
pub mod segment;
pub mod types;

use std::sync::Arc;

use async_trait::async_trait;
use common::constants::{chapter_kind, premium_job_stage};
use common::error::{AppError, AppResult};
use sea_orm::DatabaseConnection;
use tracing::Instrument;

use common::constants::{chapter_section_status, chapter_status};
use crate::contract;
use crate::pipeline::{
    GlossaryEditor, GlossaryTerm, LlmSlot, PipelineAction, PipelineRunContext, TranslationPipeline,
};
use crate::pipelines::bootstrap_qa::bootstrap::BootStrapNode;
use crate::pipelines::bootstrap_qa::orchestrator::Orchestrator;
use crate::pipelines::bootstrap_qa::params::BootstrapQaParams;

/// 注册名。
pub const PIPELINE_NAME: &str = "bootstrap_qa";

/// 只跑预分析的动作键。
pub const ACTION_BOOTSTRAP: &str = "bootstrap";

/// 现行精翻流水线的统一契约实现（注册名 [`PIPELINE_NAME`]）。
pub struct BootstrapQaPipeline;

#[async_trait]
impl TranslationPipeline for BootstrapQaPipeline {
    fn name(&self) -> &'static str {
        PIPELINE_NAME
    }

    fn description(&self) -> &'static str {
        "现行精翻流水线：全书抽样 Bootstrap + 逐章分段翻译 + 规则 QA/Repair"
    }

    fn llm_slots(&self) -> Vec<LlmSlot> {
        vec![LlmSlot::BOOTSTRAP, LlmSlot::TRANSLATE]
    }

    fn actions(&self) -> Vec<PipelineAction> {
        vec![PipelineAction {
            key: ACTION_BOOTSTRAP,
            label: "预分析",
            description: "只跑全书预分析（文风 / 角色 / 术语），不翻译",
        }]
    }

    async fn run(&self, ctx: &PipelineRunContext) -> AppResult<()> {
        self.run_impl(ctx, true).await
    }

    async fn run_action(&self, ctx: &PipelineRunContext, key: &str) -> AppResult<()> {
        if key != ACTION_BOOTSTRAP {
            return Err(AppError::BadRequest(format!("unknown_action: {key}")));
        }
        self.run_impl(ctx, false).await
    }

    fn glossary(&self) -> Option<&dyn GlossaryEditor> {
        Some(&BootstrapQaGlossary)
    }

    async fn clear_translation_state(
        &self,
        db: &DatabaseConnection,
        novel_id: &str,
    ) -> AppResult<()> {
        use common::entities::chapter_sections;
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

        // chapter_sections 是本流水线私有的块级中间态；删掉后下次运行按需重建。
        // 任务行里的 Bootstrap 断点与预分析产物不动：预分析结果继续复用。
        chapter_sections::Entity::delete_many()
            .filter(chapter_sections::Column::NovelId.eq(novel_id))
            .exec(db)
            .await?;
        Ok(())
    }
}

impl BootstrapQaPipeline {
    /// `translate == false` 时只跑预分析（对应动作 `bootstrap`），否则预分析（幂等）后接着翻译。
    async fn run_impl(&self, ctx: &PipelineRunContext, translate: bool) -> AppResult<()> {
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
            let params = BootstrapQaParams::from_value(&ctx.options.params)?;
            tracing::debug!(bootstrap_segment_size = params.bootstrap_segment_size, translation_segment_size = params.translation_segment_size, "bootstrap_qa: params");
            let node = BootStrapNode::new(
                ctx.db.clone(),
                ctx.llm.client(&LlmSlot::BOOTSTRAP)?,
                Arc::clone(&ctx.config),
                params.bootstrap_segment_size,
                params.temperature,
            );
            let job = node.get_or_create_job(&ctx.novel_id).await?;
            // 已经被取消的任务不再改阶段
            if !ctx.cancel.is_cancelled() {
                contract::report_job_stage(&ctx.db, &ctx.job_id, premium_job_stage::BOOTSTRAP).await?;
            }
            node.do_bootstrap(&job, &ctx.novel_id, ctx.cancel.clone())
                .await?;

            if !translate {
                tracing::info!("bootstrap_qa: bootstrap action requested, stopping after bootstrap");
                contract::mark_job_done(&ctx.db, &ctx.novel_id, &ctx.job_id).await?;
                return Ok(());
            }

            if ctx.cancel.is_cancelled() {
                tracing::info!("bootstrap_qa: cancelled after bootstrap, exit");
                return Ok(());
            }
            // 本次运行的任务进入翻译阶段（Bootstrap 断点可能记在更早的那条任务行上）
            contract::report_job_stage(&ctx.db, &ctx.job_id, premium_job_stage::TRANSLATING).await?;

            // 3. 翻译续跑（支持 target_chapters 切片过滤，每章完成后同步进度）
            let orch = Orchestrator::new(
                ctx.db.clone(),
                ctx.llm.client(&LlmSlot::TRANSLATE)?,
                Arc::clone(&ctx.config),
                params.translation_segment_size,
                params.temperature,
                Some(ctx.cancel.clone()),
            );
            orch.resume_selected_chapters_with_job(
                &ctx.novel_id,
                ctx.options.target_chapters.as_deref(),
                Some(&ctx.job_id),
                ctx.cancel.clone(),
            )
            .await?;

            // 结束前再同步一次最终进度（含取消前落库的块）
            sync_novel_job_progress(
                &ctx.db,
                &ctx.novel_id,
                &ctx.job_id,
                ctx.options.target_chapters.as_deref(),
            )
            .await?;

            // 4. 未取消且全部 story 章节 settled 时标当前 job 为 done
            if !ctx.cancel.is_cancelled() && all_chapters_settled(&ctx.db, &ctx.novel_id).await? {
                contract::mark_job_done(&ctx.db, &ctx.novel_id, &ctx.job_id).await?;
            }
            Ok(())
        }
        .instrument(span)
        .await
    }
}

/// `bootstrap_qa` 的术语表：只读，内容是预分析产物里的术语。
///
/// 要改术语请重跑预分析（动作 `bootstrap`）。
struct BootstrapQaGlossary;

#[async_trait]
impl GlossaryEditor for BootstrapQaGlossary {
    fn editable(&self) -> bool {
        false
    }

    async fn list(&self, db: &DatabaseConnection, novel_id: &str) -> AppResult<Vec<GlossaryTerm>> {
        let Some(product) = product::load_product(db, novel_id).await? else {
            return Ok(Vec::new());
        };
        Ok(product
            .terminology
            .iter()
            .map(|entry| GlossaryTerm {
                id: String::new(),
                source: entry.term.trim().to_owned(),
                target: entry.target_term.trim().to_owned(),
                note: (!entry.description.trim().is_empty()).then(|| entry.description.trim().to_owned()),
                origin: crate::pipeline::GLOSSARY_ORIGIN_PIPELINE.to_owned(),
            })
            .collect())
    }

    async fn upsert(
        &self,
        _db: &DatabaseConnection,
        _novel_id: &str,
        _input: crate::pipeline::GlossaryTermInput,
    ) -> AppResult<GlossaryTerm> {
        Err(AppError::BadRequest("glossary_read_only: bootstrap_qa".into()))
    }

    async fn delete(&self, _db: &DatabaseConnection, _novel_id: &str, _term_id: &str) -> AppResult<()> {
        Err(AppError::BadRequest("glossary_read_only: bootstrap_qa".into()))
    }
}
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

    let chapters = load_pending_story_chapters(db, novel_id, PIPELINE_NAME).await?;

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

/// 将 novel 当前（仅限 `story` 章节；若指定 `target_chapters` 则按章节索引过滤）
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
    use common::entities::chapter_sections as S;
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

    for chapter_id in affected_chapter_ids {
        let is_qa_failed = contract::load_chapter_translation(db, &chapter_id, PIPELINE_NAME)
            .await?
            .is_some_and(|row| row.translation_status == chapter_status::QA_FAILED);
        if is_qa_failed {
            contract::set_chapter_translation_status(
                db,
                &chapter_id,
                PIPELINE_NAME,
                chapter_status::NO_TRANSLATE,
            )
            .await?;
        }
    }
    Ok(())
}

/// 全部 `story` 章节在本流水线下是否都已 settled（每章都有 `translated` / `qa_failed` 的译文行；
/// 非 `story` 章节不参与）。
async fn all_chapters_settled(db: &DatabaseConnection, novel_id: &str) -> AppResult<bool> {
    Ok(contract::count_unsettled_story_chapters(db, novel_id, PIPELINE_NAME).await? == 0)
}

#[cfg(test)]
mod resume_helpers_tests {
    use super::{
        all_chapters_settled, ensure_story_chapter_sections, reset_failed_sections,
        sync_novel_job_progress,
    };
    use crate::test_support::{insert_novel, insert_premium_job, setup_test_db, uid};
    use common::constants::{
        chapter_kind, chapter_section_status, chapter_status, premium_job_status,
    };
    use common::doc_ir::{
        ChapterDocument, ChapterKind, DocBlock, IllustrationLayout, SceneBreakStyle,
        strip_micro_markup,
    };
    use common::entities::{chapter_sections, chapters, translation_jobs};
    use common::splitter::slice_by_scalar_range;
    use sea_orm::{
        ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, ActiveValue::Set,
    };
    use std::collections::BTreeMap;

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
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set("".into()),
            normalized_text: Set("".into()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(0),
            summary: Set(None),
        }
        .insert(db)
        .await
        .unwrap();
        if !status.is_empty() {
            crate::test_support::insert_translation(db, chapter_id, super::PIPELINE_NAME, "", status).await;
        }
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
        crate::contract::set_chapter_translation_status(
            &db,
            &c1,
            super::PIPELINE_NAME,
            chapter_status::TRANSLATED,
        )
        .await
        .unwrap();
        assert!(all_chapters_settled(&db, &novel_id).await.unwrap());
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
        let ch_story_done = uid("ch");

        for (id, idx, kind, status, doc, plain) in [
            (
                &ch_illus,
                0,
                chapter_kind::ILLUSTRATION,
                "",
                &illus_doc,
                illus_doc.to_plain_text(),
            ),
            (
                &ch_meta,
                1,
                chapter_kind::META,
                "",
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
                &ch_story_done,
                3,
                chapter_kind::STORY,
                chapter_status::TRANSLATED,
                &story_doc,
                story_plain.clone(),
            ),
        ] {
            chapters::ActiveModel {
                id: Set(id.clone()),
                novel_id: Set(novel_id.clone()),
                chapter_idx: Set(idx),
                title: Set(Some(format!("ch{idx}"))),
                chapter_kind: Set(kind.into()),
                source_text: Set(plain.clone()),
                normalized_text: Set(plain.clone()),
                source_doc_json: Set(serde_json::to_string(doc).unwrap()),
                source_text_scalar_count: Set(plain.chars().count() as i64),
                summary: Set(None),
            }
            .insert(&db)
            .await
            .unwrap();
            if !status.is_empty() {
                crate::test_support::insert_translation(&db, id, super::PIPELINE_NAME, "", status).await;
            }
        }

        ensure_story_chapter_sections(&db, &novel_id)
            .await
            .expect("first ensure_story_chapter_sections");

        // Illustration / Meta / already-translated story chapters must have 0 sections
        for skipped_id in [&ch_illus, &ch_meta, &ch_story_done] {
            let rows = chapter_sections::Entity::find()
                .filter(chapter_sections::Column::ChapterId.eq(skipped_id.as_str()))
                .all(&db)
                .await
                .unwrap();
            assert!(
                rows.is_empty(),
                "non-story/translated chapter {skipped_id} should have 0 sections"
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
    async fn all_chapters_settled_treats_non_story_chapters_as_settled() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;

        let c_illus = uid("ch");
        let c_meta = uid("ch");
        let c_story_done = uid("ch");
        let c_story_qa_failed = uid("ch");

        for (id, idx, kind, status) in [
            (&c_illus, 0, chapter_kind::ILLUSTRATION, ""),
            (&c_meta, 1, chapter_kind::META, ""),
            (&c_story_done, 2, chapter_kind::STORY, chapter_status::TRANSLATED),
            (&c_story_qa_failed, 3, chapter_kind::STORY, chapter_status::QA_FAILED),
        ] {
            chapters::ActiveModel {
                id: Set(id.clone()),
                novel_id: Set(novel_id.clone()),
                chapter_idx: Set(idx),
                title: Set(Some("t".into())),
                chapter_kind: Set(kind.into()),
                source_text: Set(String::new()),
                normalized_text: Set(String::new()),
                source_doc_json: Set(String::new()),
                source_text_scalar_count: Set(0),
                summary: Set(None),
            }
            .insert(&db)
            .await
            .unwrap();
            if !status.is_empty() {
                crate::test_support::insert_translation(&db, id, super::PIPELINE_NAME, "", status).await;
            }
        }

        // Non-story illustration/meta + translated/qa_failed story → settled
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

        // Moving it to translated → settled again
        crate::contract::set_chapter_translation_status(
            &db,
            &c_running,
            super::PIPELINE_NAME,
            chapter_status::TRANSLATED,
        )
        .await
        .unwrap();
        assert!(all_chapters_settled(&db, &novel_id).await.unwrap());
    }

    #[tokio::test]
    async fn sync_novel_job_progress_updates_translation_job_blocks() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;

        // 夹具默认按 block 计进度；这里特意从 chapter 单位起步，验证同步会改写成 block
        let job_id = uid("j");
        let mut row: translation_jobs::ActiveModel = insert_premium_job(
            &db,
            &job_id,
            &novel_id,
            "bootstrap_qa",
            premium_job_status::RUNNING,
        )
        .await
        .into();
        row.progress_unit = Set("chapter".into());
        row.update(&db).await.unwrap();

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
            chapter_kind: Set(chapter_kind::ILLUSTRATION.into()),
            source_text: Set(String::new()),
            normalized_text: Set(String::new()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(0),
            summary: Set(None),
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
                chapter_kind: Set(chapter_kind::STORY.into()),
                source_text: Set(plain.clone()),
                normalized_text: Set(plain.clone()),
                source_doc_json: Set(doc_json.clone()),
                source_text_scalar_count: Set(plain.chars().count() as i64),
                summary: Set(None),
            }
            .insert(&db)
            .await
            .unwrap();
            if !status.is_empty() {
                crate::test_support::insert_translation(&db, cid, super::PIPELINE_NAME, "", status).await;
            }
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
                crate::contract::load_chapter_translation(&db, &cid, super::PIPELINE_NAME)
                    .await
                    .unwrap()
                    .map(|row| row.translation_status)
                    .expect("translation row")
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
        use crate::pipeline::{LlmSlots, PipelineRunContext, PipelineRunOptions, TranslationPipeline};
        use crate::pipelines::bootstrap_qa::bootstrap::CheckpointState;
        use tokio_util::sync::CancellationToken;

        let db = setup_test_db().await;
        let novel_id = uid("n");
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
            (&job_active, premium_job_status::RUNNING),
        ] {
            // 夹具插的是空 checkpoint；这里补成「bootstrap 已完成」，后续运行不应再动它
            let mut row: translation_jobs::ActiveModel =
                insert_premium_job(&db, jid, &novel_id, "bootstrap_qa", status)
                    .await
                    .into();
            row.checkpoint_json = Set(completed_ck.clone());
            row.update(&db).await.unwrap();
        }

        let (llm_client, config) = dummy_llm_and_config();

        // Case 1: cancelled token on active job must NOT mark it done even when chapters are settled
        let cancel = CancellationToken::new();
        cancel.cancel();
        let ctx_cancelled = PipelineRunContext {
            db: db.clone(),
            config: std::sync::Arc::clone(&config),
            llm: LlmSlots::uniform(std::sync::Arc::clone(&llm_client)),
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
        assert_eq!(active_after_cancel.status, premium_job_status::RUNNING);

        // Case 2: uncancelled run targeting a DB-cancelled job (HTTP cancel race) must preserve CANCELLED
        let ctx_race = PipelineRunContext {
            db: db.clone(),
            config: std::sync::Arc::clone(&config),
            llm: LlmSlots::uniform(std::sync::Arc::clone(&llm_client)),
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
            llm: LlmSlots::uniform(llm_client),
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

        // Case 4: contract::mark_job_done 按点标记单个 job，也不得覆盖 CANCELLED / FAILED
        crate::contract::mark_job_done(&db, &novel_id, &job_cancelled)
            .await
            .unwrap();
        crate::contract::mark_job_done(&db, &novel_id, &job_failed)
            .await
            .unwrap();
        assert_eq!(
            status_of(job_cancelled).await,
            premium_job_status::CANCELLED
        );
        assert_eq!(status_of(job_failed).await, premium_job_status::FAILED);
    }

    #[tokio::test]
    async fn bootstrap_qa_pipeline_run_lazily_initializes_sections_and_reports_progress() {
        use crate::test_support::dummy_llm_and_config;
        use super::BootstrapQaPipeline;
        use crate::pipeline::{LlmSlots, PipelineRunContext, PipelineRunOptions, TranslationPipeline};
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
            stage: Set(String::new()),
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
            chapter_kind: Set(chapter_kind::ILLUSTRATION.into()),
            source_text: Set(String::new()),
            normalized_text: Set(String::new()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(0),
            summary: Set(None),
        }
        .insert(&db)
        .await
        .unwrap();

        chapters::ActiveModel {
            id: Set(ch_story.clone()),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(1),
            title: Set(Some("序章".into())),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(story_plain.clone()),
            normalized_text: Set(story_plain.clone()),
            source_doc_json: Set(serde_json::to_string(&story_doc).unwrap()),
            source_text_scalar_count: Set(story_plain.chars().count() as i64),
            summary: Set(None),
        }
        .insert(&db)
        .await
        .unwrap();

        let (llm_client, config) = dummy_llm_and_config();
        let ctx = PipelineRunContext {
            db: db.clone(),
            config,
            llm: LlmSlots::uniform(llm_client),
            novel_id: novel_id.clone(),
            job_id: job_id.clone(),
            options: PipelineRunOptions::default(),
            cancel: CancellationToken::new(),
        };

        BootstrapQaPipeline
            .run(&ctx)
            .await
            .expect("pipeline run with completed checkpoint");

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

    mod actions_and_glossary {
        use super::super::{BootstrapQaPipeline, ACTION_BOOTSTRAP, PIPELINE_NAME};
        use crate::pipeline::{
            GlossaryTermInput, LlmSlots, PipelineRunContext, PipelineRunOptions, TranslationPipeline,
            GLOSSARY_ORIGIN_PIPELINE,
        };
        #[allow(unused_imports)]
        use crate::pipeline::GlossaryEditor as _GlossaryEditor;

        async fn harness_job_row(
            db: &sea_orm::DatabaseConnection,
            job_id: &str,
        ) -> common::entities::translation_jobs::Model {
            use sea_orm::EntityTrait;
            common::entities::translation_jobs::Entity::find_by_id(job_id)
                .one(db)
                .await
                .unwrap()
                .expect("job exists")
        }
        use crate::pipelines::bootstrap_qa::product::{save_product, BootstrapProduct};
        use crate::test_support::{dummy_llm_and_config, insert_novel, insert_premium_job, setup_test_db, uid};
        use crate::pipelines::bootstrap_qa::bootstrap::TerminologyEntry;
        use common::error::AppError;
        use tokio_util::sync::CancellationToken;

        #[test]
        fn bootstrap_action_is_declared_and_unknown_action_is_rejected() {
            let pipeline = BootstrapQaPipeline;
            let actions = pipeline.actions();
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].key, "bootstrap");
            assert_eq!(actions[0].label, "预分析");
            assert!(!actions[0].description.is_empty());
        }

        #[tokio::test]
        async fn unknown_action_key_is_bad_request() {
            let db = setup_test_db().await;
            let (llm, config) = dummy_llm_and_config();
            let ctx = PipelineRunContext {
                db,
                config,
                llm: LlmSlots::uniform(llm),
                novel_id: "n".into(),
                job_id: "j".into(),
                options: PipelineRunOptions::default(),
                cancel: CancellationToken::new(),
            };
            let err = BootstrapQaPipeline.run_action(&ctx, "glossary").await.unwrap_err();
            assert!(matches!(err, AppError::BadRequest(ref msg) if msg == "unknown_action: glossary"), "{err:?}");
        }

        #[tokio::test]
        async fn bootstrap_action_on_a_cancelled_run_touches_nothing() {
            let db = setup_test_db().await;
            let novel_id = uid("n");
            let job_id = uid("j");
            insert_novel(&db, &novel_id).await;
            insert_premium_job(&db, &job_id, &novel_id, PIPELINE_NAME, common::constants::premium_job_status::RUNNING).await;
            let (llm, config) = dummy_llm_and_config();
            // 已取消的 token：run_action 不应碰数据库（译文行 / 阶段）
            let cancel = CancellationToken::new();
            cancel.cancel();
            let ctx = PipelineRunContext {
                db: db.clone(),
                config,
                llm: LlmSlots::uniform(llm),
                novel_id: novel_id.clone(),
                job_id: job_id.clone(),
                options: PipelineRunOptions::default(),
                cancel,
            };
            BootstrapQaPipeline.run_action(&ctx, ACTION_BOOTSTRAP).await.unwrap();
            assert!(crate::contract::load_chapter_translation(&db, "none", PIPELINE_NAME).await.unwrap().is_none());
            let job = harness_job_row(&db, &job_id).await;
            assert_eq!(job.stage, "", "cancelled run reports no stage");
        }

        #[tokio::test]
        async fn bootstrap_glossary_is_read_only() {
            let db = setup_test_db().await;
            insert_novel(&db, "n1").await;
            save_product(&db, "n1", &BootstrapProduct {
                source_language: "english".into(),
                style_notes: String::new(),
                characters: vec![],
                terminology: vec![TerminologyEntry {
                    term: "Hogwarts".into(),
                    target_term: "霍格沃茨".into(),
                    category: "location".into(),
                    description: "magic school".into(),
                }],
            }).await.unwrap();

            let editor = BootstrapQaPipeline.glossary().expect("bootstrap_qa exposes a glossary");
            assert!(!editor.editable());
            let terms = editor.list(&db, "n1").await.unwrap();
            assert_eq!(terms.len(), 1);
            assert_eq!(terms[0].source, "Hogwarts");
            assert_eq!(terms[0].target, "霍格沃茨");
            assert_eq!(terms[0].note.as_deref(), Some("magic school"));
            assert_eq!(terms[0].origin, GLOSSARY_ORIGIN_PIPELINE);
            assert!(editor.list(&db, "no_product").await.unwrap().is_empty());

            let err = editor.upsert(&db, "n1", GlossaryTermInput {
                id: None, source: "a".into(), target: "b".into(), note: None,
            }).await.unwrap_err();
            assert!(matches!(err, AppError::BadRequest(ref msg) if msg == "glossary_read_only: bootstrap_qa"), "{err:?}");
            let err = editor.delete(&db, "n1", "x").await.unwrap_err();
            assert!(matches!(err, AppError::BadRequest(ref msg) if msg == "glossary_read_only: bootstrap_qa"), "{err:?}");
        }
    }
}
