use std::sync::Arc;

use crate::config::Config;
use crate::entities::chapters as OrmChapter;
use crate::error::AppResult;
use crate::modules::translation::llm_client::LlmClient;
use crate::modules::translation::premium::agents::{QaAgent, RepairAgent, TranslatorAgent};
use crate::modules::translation::premium::context::ContextBuilder;
use crate::modules::translation::premium::segment::split_into_segments;
use sea_orm::ActiveModelTrait;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, Set};

const MAX_REPAIR_ROUNDS: usize = 2;

/// 逐章编排器
pub struct Orchestrator {
    db: DatabaseConnection,
    translator: Arc<TranslatorAgent>,
    qa: QaAgent,
    repair: Arc<RepairAgent>,
    context: ContextBuilder,
    translation_segment_size: usize,
}

impl Orchestrator {
    pub fn new(db: DatabaseConnection, llm_client: Arc<LlmClient>, config: Arc<Config>) -> Self {
        let translator = Arc::new(TranslatorAgent::new(Arc::clone(&llm_client), Arc::clone(&config)));
        let repair = Arc::new(RepairAgent::new(Arc::clone(&translator)));
        // 翻译段大小：从 LlmClient 读 effective 值（model 级 → provider 级 → 默认 10000）
        let translation_segment_size = llm_client.translation_segment_size;
        Self {
            db: db.clone(),
            translator,
            qa: QaAgent,
            repair,
            context: ContextBuilder::new(db),
            translation_segment_size,
        }
    }

    pub async fn run_chapter_loop(&self, novel_id: &str) -> AppResult<()> {
        let chapters = self.load_chapters_in_order(novel_id).await?;
        for chapter in chapters {
            if let Err(e) = self.translate_chapter(&chapter.id).await {
                tracing::warn!(chapter_id = %chapter.id, error = %e, "translate_chapter failed, skipping");
            }
        }
        Ok(())
    }

    /// 翻译一章：segment 循环 → translator/qa/repair → 拼接存 chapters.translation_text
    async fn translate_chapter(&self, chapter_id: &str) -> AppResult<()> {
        use crate::entities::chapter_sections;

        // 查 chapter 拿 novel_id（build_book_prefix 需要 novel_id）
        let chapter = OrmChapter::Entity::find_by_id(chapter_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| crate::error::AppError::NotFound("chapter".into()))?;
        let novel_id = chapter.novel_id.clone();

        // 标记 translating
        self.set_chapter_status(chapter_id, "translating").await?;

        let book_prefix = self.context.build_book_prefix(&novel_id).await?;
        let chapter_prefix = self.context.build_chapter_prefix(chapter_id).await?;

        // 加载章节 sections（按 idx 序）
        let sections: Vec<chapter_sections::Model> = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(chapter_id))
            .order_by_asc(chapter_sections::Column::SectionIdx)
            .all(&self.db)
            .await?;
        let seg_input: Vec<(usize, String, String)> = sections
            .iter()
            .map(|s| (s.section_idx as usize, s.id.clone(), s.source_text.clone()))
            .collect();

        let segments = split_into_segments(&seg_input, self.translation_segment_size);

        // 收集所有 section 译文（idx, 译文），按 idx 排序拼接
        let mut collected: Vec<(usize, String)> = Vec::new();
        let mut left_context: Option<String> = None;
        // chapter_failed 仅在 translator/repair 返回 Err 时置位（翻译/修复彻底失败）。
        // 注意：QA 持续不通过但 repair 返回 Ok（带未修复译文）时，章仍标记 translated
        // （译文可用优先于严格 qa_failed，MVP 取舍；详见 spec §6 张力）。
        let mut chapter_failed = false;

        for segment in &segments {
            let mut out = match self
                .translator
                .translate(segment, &book_prefix, &chapter_prefix, left_context.as_deref(), None)
                .await
            {
                Ok(o) => o,
                Err(e) => {
                    tracing::warn!(error = %e, "translate segment failed");
                    chapter_failed = true;
                    break;
                }
            };

            // QA + Repair 循环
            for _round in 0..MAX_REPAIR_ROUNDS {
                let report = self.qa.check(segment, &out);
                if report.passed {
                    break;
                }
                tracing::warn!(issues = ?report.issues, "QA failed, repairing");
                out = match self
                    .repair
                    .repair(segment, &book_prefix, &chapter_prefix, left_context.as_deref(), &report)
                    .await
                {
                    Ok(o) => o,
                    Err(e) => {
                        tracing::warn!(error = %e, "repair failed");
                        break;
                    }
                };
            }

            // 收集（最后一个 out 的 per-section）
            for (i, id) in segment.sections.iter().enumerate() {
                if let Some(ts) = out.sections.iter().find(|s| s.id == id.1) {
                    collected.push((id.0, ts.translation.clone()));
                }
            }
            // 更新左邻（最后一个 section 译文）
            left_context = out.sections.last().map(|s| s.translation.clone());
        }

        // 拼接成整章（按 idx 排序）
        collected.sort_by_key(|(idx, _)| *idx);
        let chapter_text = collected
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");

        let status = if chapter_failed { "qa_failed" } else { "translated" };
        self.commit_chapter(chapter_id, &chapter_text, status).await?;
        Ok(())
    }

    async fn set_chapter_status(&self, chapter_id: &str, status: &str) -> AppResult<()> {
        let model = OrmChapter::Entity::find_by_id(chapter_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| crate::error::AppError::NotFound("chapter".into()))?;
        let mut am: OrmChapter::ActiveModel = model.into();
        am.translation_status = Set(status.to_string());
        am.update(&self.db).await?;
        Ok(())
    }

    async fn commit_chapter(&self, chapter_id: &str, text: &str, status: &str) -> AppResult<()> {
        let model = OrmChapter::Entity::find_by_id(chapter_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| crate::error::AppError::NotFound("chapter".into()))?;
        let mut am: OrmChapter::ActiveModel = model.into();
        am.translation_text = Set(text.to_string());
        am.translation_status = Set(status.to_string());
        am.update(&self.db).await?;
        Ok(())
    }

    async fn load_chapters_in_order(&self, novel_id: &str) -> AppResult<Vec<OrmChapter::Model>> {
        let chapters = OrmChapter::Entity::find()
            .filter(OrmChapter::Column::NovelId.eq(novel_id))
            .order_by_asc(OrmChapter::Column::ChapterIdx)
            .all(&self.db)
            .await?;
        Ok(chapters)
    }
}
