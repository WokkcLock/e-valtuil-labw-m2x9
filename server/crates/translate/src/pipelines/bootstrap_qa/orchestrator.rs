use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use common::config::Config;
use common::constants::{chapter_kind, chapter_section_status, chapter_status};
use common::doc_ir::strip_micro_markup;
use common::entities::chapters as OrmChapter;
use common::error::AppResult;
use crate::contract::{
    ChapterTranslationInput, ChapterTranslationOutput, persist_chapter_translation,
    resolve_chapter_source_doc,
};
use crate::llm_client::LlmClient;
use crate::pipelines::bootstrap_qa::agents::{QaAgent, RepairAgent, TranslatorAgent};
use crate::pipelines::bootstrap_qa::context::ContextBuilder;
use crate::pipelines::bootstrap_qa::segment::split_into_segments;
use crate::pipelines::bootstrap_qa::types::TranslationOutput;
use sea_orm::ActiveModelTrait;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, Set};

const MAX_REPAIR_ROUNDS: usize = 2;

/// 判断 glossary 条目是否适合 QA 的 `contains(source)` 检查。
///
/// 当 target 含 source 子串（含 source==target 的情况）时返回 false：
/// 此时译文正确使用 target 也会命中 source 子串，QA 无法区分"用了译名"和"残留原文"，
/// 会误报 TermMissing。这类条目（典型如中文专名 source==target 不译）必须跳过。
pub fn is_qa_checkable_term(source: &str, target: &str) -> bool {
    !target.contains(source)
}

/// 把一段的译文逐 section 落库：translation_text + status=translated
///
/// 抽成接 `db` 的自由函数，便于在 Orchestrator 之外独立测试
/// （Orchestrator 字段私有，构造需 Arc<LlmClient>/Arc<Config>，测试不友好）。
pub async fn persist_segment(db: &DatabaseConnection, out: &TranslationOutput) -> AppResult<()> {
    use common::entities::chapter_sections;
    for s in &out.sections {
        chapter_sections::Entity::update_many()
            .col_expr(
                chapter_sections::Column::TranslationText,
                Expr::value(s.translation.clone()),
            )
            .col_expr(
                chapter_sections::Column::TranslationStatus,
                Expr::value(chapter_section_status::TRANSLATED),
            )
            .filter(chapter_sections::Column::Id.eq(&s.id))
            .exec(db)
            .await?;
    }
    Ok(())
}

/// 段失败：标该段 sections=failed（不阻塞后续段）
pub async fn mark_segment_failed(db: &DatabaseConnection, section_ids: &[String]) -> AppResult<()> {
    use common::entities::chapter_sections;
    chapter_sections::Entity::update_many()
        .col_expr(
            chapter_sections::Column::TranslationStatus,
            Expr::value(chapter_section_status::FAILED),
        )
        .filter(chapter_sections::Column::Id.is_in(section_ids.to_vec()))
        .exec(db)
        .await?;
    Ok(())
}

/// 加载章内待翻译 sections（status IN no_translate/translating），按 section_idx 序。
/// translating 视为待翻译（段内未完成，重翻）。
/// 抽成接 `db` 的自由函数便于独立测试。
pub async fn load_pending_sections(
    db: &DatabaseConnection,
    chapter_id: &str,
) -> AppResult<Vec<common::entities::chapter_sections::Model>> {
    use common::entities::chapter_sections;
    let pending = chapter_sections::Entity::find()
        .filter(chapter_sections::Column::ChapterId.eq(chapter_id))
        .filter(
            chapter_sections::Column::TranslationStatus
                .eq(chapter_section_status::NO_TRANSLATE)
                .or(chapter_sections::Column::TranslationStatus.eq(chapter_section_status::TRANSLATING)),
        )
        .order_by_asc(chapter_sections::Column::SectionIdx)
        .all(db)
        .await?;
    Ok(pending)
}

/// 章末汇总：全 translated→translated；含 failed→qa_failed；否则 translating。
///
/// - 当 `sections` 为空时，绝不把含有可翻译正文的章节虚判为 `translated`：
///   - IR 章节仅在 `valid_block_ids` 为空时落空 `spans: []` 并标 `translated`，否则置回 `no_translate`；
///   - 老章节仅在 `source_text` 与 `normalized_text` 均为空白时标 `translated`，否则置回 `no_translate`。
/// - 当 `sections` 非空且章节持有 `source_doc_json`，且全部 sections 与 `TranslatableBlock` 的
///   `block_idx` 构成严格双射（无非法 idx、无重复且数量完全一致）时，仅采集 `translated` 状态的非空可见译文，
///   构造 `ChapterTranslationOutput::from_one_to_one("bootstrap_qa", ...)` 经 `persist_chapter_translation`
///   单次清洗并落库（自动派生 `translated_title` 与 `translation_text`）。
/// - 否则走老章节兼容逻辑，仅拼接 `translated` 状态的非空译文。
pub async fn finalize_chapter_status(db: &DatabaseConnection, chapter_id: &str) -> AppResult<()> {
    use common::entities::{chapter_sections, chapters};
    let sections = chapter_sections::Entity::find()
        .filter(chapter_sections::Column::ChapterId.eq(chapter_id))
        .order_by_asc(chapter_sections::Column::SectionIdx)
        .all(db)
        .await?;

    let model = chapters::Entity::find_by_id(chapter_id)
        .one(db)
        .await?
        .ok_or_else(|| common::error::AppError::NotFound("chapter".into()))?;

    let has_source_doc = !model.source_doc_json.trim().is_empty();

    if sections.is_empty() {
        if has_source_doc {
            let source_doc = resolve_chapter_source_doc(&model)?;
            let has_translatable_blocks = ChapterTranslationInput::from_doc(
                &model.id,
                usize::try_from(model.chapter_idx).unwrap_or(0),
                model.title.clone(),
                &source_doc,
            )
            .iter_blocks()
            .next()
            .is_some();

            if has_translatable_blocks {
                let mut am: chapters::ActiveModel = model.into();
                am.translation_status = Set(chapter_status::NO_TRANSLATE.to_string());
                am.update(db).await?;
            } else {
                let output = ChapterTranslationOutput::from_one_to_one(
                    "bootstrap_qa",
                    None,
                    BTreeMap::new(),
                    source_doc.footnotes.clone(),
                );
                persist_chapter_translation(
                    db,
                    chapter_id,
                    &source_doc,
                    output,
                    chapter_status::TRANSLATED,
                )
                .await?;
            }
            return Ok(());
        }

        let is_genuinely_empty =
            model.source_text.trim().is_empty() && model.normalized_text.trim().is_empty();
        let mut am: chapters::ActiveModel = model.into();
        if is_genuinely_empty {
            am.translation_text = Set(String::new());
            am.translation_status = Set(chapter_status::TRANSLATED.to_string());
        } else {
            am.translation_status = Set(chapter_status::NO_TRANSLATE.to_string());
        }
        am.update(db).await?;
        return Ok(());
    }

    let all_translated = sections
        .iter()
        .all(|s| s.translation_status == chapter_section_status::TRANSLATED);
    let has_failed = sections
        .iter()
        .any(|s| s.translation_status == chapter_section_status::FAILED);
    let status = if all_translated {
        chapter_status::TRANSLATED
    } else if has_failed {
        chapter_status::QA_FAILED
    } else {
        chapter_status::TRANSLATING
    };

    if has_source_doc {
        let source_doc = resolve_chapter_source_doc(&model)?;
        let valid_block_ids: HashSet<u32> = ChapterTranslationInput::from_doc(
            &model.id,
            usize::try_from(model.chapter_idx).unwrap_or(0),
            model.title.clone(),
            &source_doc,
        )
        .iter_blocks()
        .map(|b| b.block_idx)
        .collect();

        let mut seen_block_ids = HashSet::with_capacity(sections.len());
        let all_sections_biject_blocks = sections.iter().all(|s| {
            u32::try_from(s.section_idx)
                .ok()
                .is_some_and(|idx| valid_block_ids.contains(&idx) && seen_block_ids.insert(idx))
        }) && seen_block_ids.len() == valid_block_ids.len();

        if all_sections_biject_blocks {
            let mut block_map: BTreeMap<u32, String> = BTreeMap::new();
            for s in &sections {
                if s.translation_status != chapter_section_status::TRANSLATED {
                    continue;
                }
                if let Ok(idx) = u32::try_from(s.section_idx) {
                    let trimmed = s.translation_text.trim();
                    if !strip_micro_markup(trimmed).trim().is_empty() {
                        block_map.insert(idx, trimmed.to_owned());
                    }
                }
            }
            let output = ChapterTranslationOutput::from_one_to_one(
                "bootstrap_qa",
                None,
                block_map,
                source_doc.footnotes.clone(),
            );
            persist_chapter_translation(db, chapter_id, &source_doc, output, status).await?;
            return Ok(());
        }
    }

    // 兼容存量无 source_doc_json 或旧按句切分章节：按 idx 序仅拼接 translated 状态的非空译文
    let text = sections
        .iter()
        .filter(|s| s.translation_status == chapter_section_status::TRANSLATED)
        .map(|s| s.translation_text.as_str())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");

    let mut am: chapters::ActiveModel = model.into();
    am.translation_text = Set(text);
    am.translation_status = Set(status.to_string());
    am.update(db).await?;
    Ok(())
}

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
    /// `translation_segment_size`：翻译 segment 目标大小（scalar 数），由流水线参数 `BootstrapQaParams` 给出。
    pub fn new(
        db: DatabaseConnection,
        llm_client: Arc<LlmClient>,
        config: Arc<Config>,
        translation_segment_size: usize,
    ) -> Self {
        let translator = Arc::new(TranslatorAgent::new(Arc::clone(&llm_client), Arc::clone(&config)));
        let repair = Arc::new(RepairAgent::new(Arc::clone(&translator)));
        Self {
            db: db.clone(),
            translator,
            qa: QaAgent,
            repair,
            context: ContextBuilder::new(db),
            translation_segment_size,
        }
    }

    /// 逐章翻译循环（断点续跑）：跳过已 translated 的章。
    /// `cancel`：每章开始前检查，已取消则提前退出。
    pub async fn resume_chapter_loop(
        &self,
        novel_id: &str,
        cancel: CancellationToken,
    ) -> AppResult<()> {
        self.resume_selected_chapters(novel_id, None, cancel).await
    }

    /// 逐章翻译循环（支持 `target_chapters` 切片过滤，供 `bench` 只翻指定章节）。
    pub async fn resume_selected_chapters(
        &self,
        novel_id: &str,
        target_chapters: Option<&[usize]>,
        cancel: CancellationToken,
    ) -> AppResult<()> {
        self.resume_selected_chapters_with_job(novel_id, target_chapters, None, cancel)
            .await
    }

    /// 逐章翻译循环（支持 `target_chapters` 切片过滤与可选 `job_id` 通用进度汇报）。
    pub async fn resume_selected_chapters_with_job(
        &self,
        novel_id: &str,
        target_chapters: Option<&[usize]>,
        job_id: Option<&str>,
        cancel: CancellationToken,
    ) -> AppResult<()> {
        let chapters = self.load_chapters_in_order(novel_id).await?;
        for chapter in chapters {
            // 章间检查点：已取消则提前退出
            if cancel.is_cancelled() {
                tracing::info!("resume_chapter_loop cancelled, exit");
                return Ok(());
            }
            if let Some(allowed) = target_chapters {
                let idx = usize::try_from(chapter.chapter_idx).unwrap_or(usize::MAX);
                if !allowed.contains(&idx) {
                    continue;
                }
            }
            // 跳过已完成章、skipped 章与非 story 章（插画页 / 版权页不进翻译）
            if chapter.translation_status == chapter_status::TRANSLATED
                || chapter.translation_status == chapter_status::SKIPPED
                || chapter.chapter_kind != chapter_kind::STORY
            {
                continue;
            }
            if let Err(e) = self.translate_chapter(&chapter.id, cancel.clone()).await {
                tracing::warn!(chapter_id = %chapter.id, error = %e, "translate_chapter failed, skipping");
            }
            if let Some(jid) = job_id
                && let Err(e) = crate::pipelines::bootstrap_qa::sync_novel_job_progress(
                    &self.db,
                    novel_id,
                    jid,
                    target_chapters,
                )
                .await
            {
                tracing::warn!(job_id = %jid, error = %e, "sync_novel_job_progress failed");
            }
        }
        Ok(())
    }

    /// 翻译一章（断点续跑）：只翻 pending sections；left_context 从 DB 已落库译文取；
    /// 章末由 finalize_chapter_status 从 sections 汇总状态 + 拼接译文。
    /// `cancel`：每段开始前检查，已取消则提前退出（已落库的段保留，下次 resume 续跑）。
    pub async fn translate_chapter(
        &self,
        chapter_id: &str,
        cancel: CancellationToken,
    ) -> AppResult<()> {
        use common::entities::chapter_sections;

        // 查 chapter 拿 novel_id（build_book_prefix 需要 novel_id）
        let chapter = OrmChapter::Entity::find_by_id(chapter_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| common::error::AppError::NotFound("chapter".into()))?;
        if chapter.translation_status == chapter_status::SKIPPED
            || chapter.chapter_kind != chapter_kind::STORY
        {
            tracing::debug!(
                chapter_id,
                chapter_kind = %chapter.chapter_kind,
                translation_status = %chapter.translation_status,
                "translate_chapter: skipping non-story or skipped chapter"
            );
            return Ok(());
        }
        let novel_id = chapter.novel_id.clone();

        // 读 novel.source_language（bootstrap 落库），供 translator 拼 source 特定规则段
        let source_lang = {
            use crate::pipelines::bootstrap_qa::bootstrap::SourceLanguage;
            use common::entities::novels;
            novels::Entity::find_by_id(&novel_id)
                .one(&self.db)
                .await?
                .and_then(|n| n.source_language)
                .and_then(|s| serde_json::from_str::<SourceLanguage>(&format!("\"{s}\"")).ok())
                .unwrap_or(SourceLanguage::Other)
        };

        // 加载本 novel 的 glossary 原文 term 列表（QA 用：拦截译文残留原文术语）
        // 仅 NOVEL scope，与 ContextBuilder::build_book_prefix 的查询范围对齐；
        // 未来若引入 global/series/user scope 术语，两处需同步。
        let glossary_terms: Vec<String> = {
            use common::constants::{glossary_scope_type, glossary_status};
            use common::entities::glossary_entries;
            glossary_entries::Entity::find()
                .filter(glossary_entries::Column::ScopeType.eq(glossary_scope_type::NOVEL))
                .filter(glossary_entries::Column::ScopeId.eq(&novel_id))
                .filter(
                    glossary_entries::Column::Status
                        .eq(glossary_status::APPROVED)
                        .or(glossary_entries::Column::Status.eq(glossary_status::FROZEN)),
                )
                .all(&self.db)
                .await?
                .into_iter()
                .filter_map(|e| {
                    let src = e.source_term.as_deref()?;
                    let tgt = e.target_term.as_deref().unwrap_or("");
                    // 跳过 target 含 source 的条目（含 source==target 的不译专名，如「木良市」）：
                    // 否则译文正确用 target 也会命中 source → TermMissing 误报
                    if is_qa_checkable_term(src, tgt) {
                        Some(src.to_string())
                    } else {
                        None
                    }
                })
                .collect()
        };

        // 加载 character 原文 name 列表（QA 用：拦截人物未译）。
        // 从该 novel 的 premium job.checkpoint_json 反序列化 CheckpointState，取 analysis.characters[].name。
        // 取不到（无 job / checkpoint 损坏 / bootstrap 未产角色）→ 空列表，QA 人物检查为 no-op。
        let character_names: Vec<String> = {
            use common::entities::translation_jobs as J;
            use crate::pipelines::bootstrap_qa::bootstrap::CheckpointState;
            J::Entity::find()
                .filter(J::Column::NovelId.eq(&novel_id))
                .filter(J::Column::JobKind.eq("premium"))
                // 同 novel 可能有多条 premium job（取消重发/recover 残留）：取最新一条，
                // 避免取到旧的不完整 checkpoint 导致 character_names 静默为空
                .order_by_desc(J::Column::CreatedAt)
                .one(&self.db)
                .await?
                .and_then(|j| serde_json::from_str::<CheckpointState>(&j.checkpoint_json).ok())
                .map(|ck| ck.analysis.characters.into_iter().map(|c| c.name).collect())
                .unwrap_or_default()
        };

        // 标记 translating
        self.set_chapter_status(chapter_id, chapter_status::TRANSLATING).await?;

        let book_prefix = self.context.build_book_prefix(&novel_id).await?;
        let chapter_prefix = self.context.build_chapter_prefix(chapter_id).await?;

        // 加载全部 sections（按 idx 序）—— 用于 left_context 衔接 + finalize 汇总
        let all: Vec<chapter_sections::Model> = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(chapter_id))
            .order_by_asc(chapter_sections::Column::SectionIdx)
            .all(&self.db)
            .await?;

        // 只翻 pending（status IN no_translate/translating）
        let pending = load_pending_sections(&self.db, chapter_id).await?;

        // 章已无待翻译：直接 finalize（仍需汇总状态/拼接译文）
        if pending.is_empty() {
            finalize_chapter_status(&self.db, chapter_id).await?;
            return Ok(());
        }

        // left_context 初始值：取 all 里最后一个 translated section 的译文（段间衔接）
        let mut left_context: Option<String> = all
            .iter()
            .rev()
            .find(|s| s.translation_status == chapter_section_status::TRANSLATED)
            .map(|s| s.translation_text.clone());

        let seg_input: Vec<(usize, String, String)> = pending
            .iter()
            .map(|s| (s.section_idx as usize, s.id.clone(), s.source_text.clone()))
            .collect();
        let segments = split_into_segments(&seg_input, self.translation_segment_size);

        for segment in &segments {
            // 段间检查点：已取消则提前退出（已落库的段保留，下次 resume 续跑）
            if cancel.is_cancelled() {
                tracing::info!(chapter_id, "translate_chapter cancelled mid-chapter, exit");
                return Ok(());
            }
            let mut out = match self
                .translator
                .translate(segment, &book_prefix, &chapter_prefix, source_lang, left_context.as_deref(), None)
                .await
            {
                Ok(o) => o,
                Err(e) => {
                    // 段翻译失败：标该段 sections=failed，**不 break**，继续下一段
                    tracing::warn!(error = %e, "translate segment failed");
                    let failed_ids = segment
                        .sections
                        .iter()
                        .map(|(_, id, _)| id.clone())
                        .collect::<Vec<_>>();
                    if let Err(pe) = mark_segment_failed(&self.db, &failed_ids).await {
                        tracing::warn!(error = %pe, "mark_segment_failed failed");
                    }
                    continue;
                }
            };

            // QA + Repair 循环
            for _round in 0..MAX_REPAIR_ROUNDS {
                let report = self.qa.check(segment, &out, &glossary_terms, &character_names);
                if report.passed {
                    break;
                }
                tracing::warn!(issues = ?report.issues, "QA failed, repairing");
                out = match self
                    .repair
                    .repair(segment, &book_prefix, &chapter_prefix, source_lang, left_context.as_deref(), &report)
                    .await
                {
                    Ok(o) => o,
                    Err(e) => {
                        tracing::warn!(error = %e, "repair failed");
                        break;
                    }
                };
            }

            // 段级落库：每段翻译完成后立即把译文写入 chapter_sections（断点重启安全）
            if let Err(pe) = persist_segment(&self.db, &out).await {
                tracing::warn!(error = %pe, "persist_segment failed");
            }

            // 更新左邻（最后一个 section 译文）
            left_context = out.sections.last().map(|s| s.translation.clone());
        }

        // 章末：从 sections 汇总状态 + 拼接译文（不再用 in-memory collected）
        finalize_chapter_status(&self.db, chapter_id).await?;
        Ok(())
    }

    async fn set_chapter_status(&self, chapter_id: &str, status: &str) -> AppResult<()> {
        let model = OrmChapter::Entity::find_by_id(chapter_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| common::error::AppError::NotFound("chapter".into()))?;
        let mut am: OrmChapter::ActiveModel = model.into();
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

#[cfg(test)]
mod tests {
    use super::{finalize_chapter_status, load_pending_sections, mark_segment_failed, persist_segment};
    use common::constants::{chapter_kind, chapter_section_status, chapter_status};
    use common::entities::{chapter_sections, chapters, novels};
    use crate::test_support::setup_test_db;
    use crate::pipelines::bootstrap_qa::types::{TranslationOutput, TranslatedSection};
    use crate::pipelines::bootstrap_qa::params::BootstrapQaParams;
    use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, ActiveValue::Set};

    /// 构造测试用 chapter + N 个 section（translation_status=no_translate）
    async fn seed_chapter_with_sections(
        db: &sea_orm::DatabaseConnection,
        chapter_id: &str,
        section_ids: &[&str],
    ) {
        let now = chrono::Utc::now().timestamp();
        // novel 外键（FK 启用）
        novels::ActiveModel {
            id: Set("n_test".into()),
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

        chapters::ActiveModel {
            id: Set(chapter_id.to_string()),
            novel_id: Set("n_test".into()),
            chapter_idx: Set(0),
            title: Set(None),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set("".into()),
            normalized_text: Set("".into()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(0),
            summary: Set(None),
            translation_text: Set("".into()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_section_status::NO_TRANSLATE.into()),
        }
        .insert(db)
        .await
        .expect("insert chapter");

        for (i, sid) in section_ids.iter().enumerate() {
            chapter_sections::ActiveModel {
                id: Set((*sid).to_string()),
                chapter_id: Set(chapter_id.to_string()),
                novel_id: Set("n_test".into()),
                section_idx: Set(i as i64),
                source_text_scalar_start: Set(0),
                source_text_scalar_end: Set(0),
                source_text: Set(format!("原文{i}")),
                source_text_scalar_count: Set(0),
                status: Set(chapter_section_status::NO_TRANSLATE.into()),
                translation_text: Set("".into()),
                translation_status: Set(chapter_section_status::NO_TRANSLATE.into()),
                created_at: Set(now),
            }
            .insert(db)
            .await
            .expect("insert section");
        }
    }

    async fn load_section_status_text(
        db: &sea_orm::DatabaseConnection,
        sid: &str,
    ) -> (String, String) {
        let m = chapter_sections::Entity::find_by_id(sid)
            .one(db)
            .await
            .expect("query section")
            .expect("section missing");
        (m.translation_status, m.translation_text)
    }

    /// 设置某 section 的 translation_status + translation_text（用 update_many）
    async fn set_section_state(
        db: &sea_orm::DatabaseConnection,
        sid: &str,
        status: &str,
        text: &str,
    ) {
        use sea_orm::sea_query::Expr;
        chapter_sections::Entity::update_many()
            .col_expr(
                chapter_sections::Column::TranslationStatus,
                Expr::value(status),
            )
            .col_expr(
                chapter_sections::Column::TranslationText,
                Expr::value(text),
            )
            .filter(chapter_sections::Column::Id.eq(sid))
            .exec(db)
            .await
            .expect("set_section_state");
    }

    async fn load_chapter_status_text(
        db: &sea_orm::DatabaseConnection,
        chapter_id: &str,
    ) -> (String, String) {
        let m = chapters::Entity::find_by_id(chapter_id)
            .one(db)
            .await
            .expect("query chapter")
            .expect("chapter missing");
        (m.translation_status, m.translation_text)
    }

    #[tokio::test]
    async fn persist_segment_writes_translated() {
        let db = setup_test_db().await;
        seed_chapter_with_sections(&db, "c1", &["s1", "s2"]).await;

        let out = TranslationOutput {
            sections: vec![
                TranslatedSection { id: "s1".into(), translation: "译1".into() },
                TranslatedSection { id: "s2".into(), translation: "译2".into() },
            ],
        };
        persist_segment(&db, &out).await.expect("persist_segment");

        let (st1, tx1) = load_section_status_text(&db, "s1").await;
        let (st2, tx2) = load_section_status_text(&db, "s2").await;
        assert_eq!(st1, chapter_section_status::TRANSLATED);
        assert_eq!(tx1, "译1");
        assert_eq!(st2, chapter_section_status::TRANSLATED);
        assert_eq!(tx2, "译2");
    }

    #[tokio::test]
    async fn mark_segment_failed_sets_failed() {
        let db = setup_test_db().await;
        seed_chapter_with_sections(&db, "c1", &["s1", "s2"]).await;

        // 仅标 s1=failed，s2 应保持不变
        mark_segment_failed(&db, &["s1".to_string()])
            .await
            .expect("mark_segment_failed");

        let (st1, _) = load_section_status_text(&db, "s1").await;
        let (st2, _) = load_section_status_text(&db, "s2").await;
        assert_eq!(st1, chapter_section_status::FAILED);
        assert_eq!(
            st2, chapter_section_status::NO_TRANSLATE,
            "未传入的 section 状态不应被改动"
        );
    }

    #[tokio::test]
    async fn load_pending_sections_filters_translated() {
        let db = setup_test_db().await;
        // 1 章 4 section：s0/s1=translated，s2=no_translate，s3=translating
        seed_chapter_with_sections(&db, "c1", &["s0", "s1", "s2", "s3"]).await;
        set_section_state(&db, "s0", chapter_section_status::TRANSLATED, "译0").await;
        set_section_state(&db, "s1", chapter_section_status::TRANSLATED, "译1").await;
        // s2 默认 no_translate；s3 设为 translating
        set_section_state(&db, "s3", chapter_section_status::TRANSLATING, "").await;

        let pending = load_pending_sections(&db, "c1").await.expect("load_pending_sections");
        let ids: Vec<&str> = pending.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["s2", "s3"], "translating 应被纳入待翻译，translated 应过滤");
    }

    #[tokio::test]
    async fn finalize_all_translated() {
        let db = setup_test_db().await;
        seed_chapter_with_sections(&db, "c1", &["s0", "s1"]).await;
        set_section_state(&db, "s0", chapter_section_status::TRANSLATED, "译0").await;
        set_section_state(&db, "s1", chapter_section_status::TRANSLATED, "译1").await;

        finalize_chapter_status(&db, "c1").await.expect("finalize");

        let (st, text) = load_chapter_status_text(&db, "c1").await;
        assert_eq!(st, chapter_status::TRANSLATED);
        assert_eq!(text, "译0\n\n译1", "translation_text 应按 idx 拼接全部译文");
    }

    #[tokio::test]
    async fn finalize_with_failed() {
        let db = setup_test_db().await;
        seed_chapter_with_sections(&db, "c1", &["s0", "s1", "s2"]).await;
        set_section_state(&db, "s0", chapter_section_status::TRANSLATED, "译0").await;
        set_section_state(&db, "s1", chapter_section_status::FAILED, "").await;
        set_section_state(&db, "s2", chapter_section_status::TRANSLATED, "译2").await;

        finalize_chapter_status(&db, "c1").await.expect("finalize");

        let (st, _) = load_chapter_status_text(&db, "c1").await;
        assert_eq!(st, chapter_status::QA_FAILED, "含 failed → qa_failed");
    }

    #[tokio::test]
    async fn finalize_with_pending() {
        let db = setup_test_db().await;
        seed_chapter_with_sections(&db, "c1", &["s0", "s1"]).await;
        set_section_state(&db, "s0", chapter_section_status::TRANSLATED, "译0").await;
        // s1 保持 no_translate
        finalize_chapter_status(&db, "c1").await.expect("finalize");

        let (st, _) = load_chapter_status_text(&db, "c1").await;
        assert_eq!(st, chapter_status::TRANSLATING, "含 no_translate → translating");
    }

    #[test]
    fn is_qa_checkable_term_skips_when_target_contains_source() {
        use super::is_qa_checkable_term;
        // source==target（中文专名不译）：译文正确用 target 也会命中 source → 不可检查
        assert!(!is_qa_checkable_term("木良市", "木良市"));
        // target 含 source 子串：同样无法区分"用译名"与"残留原文"
        assert!(!is_qa_checkable_term("コギ", "店舗コギ"));
    }

    #[test]
    fn is_qa_checkable_term_keeps_translated_pairs() {
        use super::is_qa_checkable_term;
        // 正常译名（target 不含 source）：可检查
        assert!(is_qa_checkable_term("タバスコ", "塔巴斯科"));
        assert!(is_qa_checkable_term("パティスリー・コギ", "科吉甜点店"));
    }

    #[tokio::test]
    async fn finalize_chapter_status_writes_translation_doc_json_and_title_for_ir_chapter() {
        use crate::contract::ChapterTranslationOutput;
        use common::doc_ir::{
            ChapterDocument, ChapterKind, DocBlock, IllustrationLayout, SceneBreakStyle,
        };
        use std::collections::BTreeMap;

        let db = setup_test_db().await;
        let now = chrono::Utc::now().timestamp();
        novels::ActiveModel {
            id: Set("n_ir".into()),
            user_id: Set("u".into()),
            folder_id: Set(None),
            title: Set("IR Novel".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("ir.epub".into()),
            storage_path: Set("ir".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        }
        .insert(&db)
        .await
        .unwrap();

        let mut source_footnotes = BTreeMap::new();
        source_footnotes.insert(
            "fn_1".to_string(),
            "注：<script>bad()</script><em>破晓</em>指清晨。".to_string(),
        );
        let source_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "Chapter 1 <em>Dawn</em>".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "First paragraph.".into(),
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
                DocBlock::Paragraph {
                    idx: 4,
                    text: "Second paragraph.".into(),
                    quote_group: None,
                },
            ],
            source_footnotes,
        );
        let source_doc_json = serde_json::to_string(&source_doc).unwrap();
        let plain = source_doc.to_plain_text();

        // Part A: all translated, including H1 with dirty <script> + <em>
        chapters::ActiveModel {
            id: Set("c_ir_ok".into()),
            novel_id: Set("n_ir".into()),
            chapter_idx: Set(0),
            title: Set(Some("Chapter 1 Dawn".into())),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(plain.clone()),
            normalized_text: Set(plain.clone()),
            source_doc_json: Set(source_doc_json.clone()),
            source_text_scalar_count: Set(plain.chars().count() as i64),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::TRANSLATING.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        for (sid, sidx, status, text) in [
            (
                "s_ok_0",
                0i64,
                chapter_section_status::TRANSLATED,
                "第一章 <script>alert(1)</script><em>破晓</em>",
            ),
            (
                "s_ok_1",
                1i64,
                chapter_section_status::TRANSLATED,
                "第一段<strong>重点</strong>内容。",
            ),
            (
                "s_ok_4",
                4i64,
                chapter_section_status::TRANSLATED,
                "第二段正文。",
            ),
        ] {
            chapter_sections::ActiveModel {
                id: Set(sid.into()),
                chapter_id: Set("c_ir_ok".into()),
                novel_id: Set("n_ir".into()),
                section_idx: Set(sidx),
                source_text_scalar_start: Set(0),
                source_text_scalar_end: Set(0),
                source_text: Set("src".into()),
                source_text_scalar_count: Set(3),
                status: Set("active".into()),
                translation_text: Set(text.into()),
                translation_status: Set(status.into()),
                created_at: Set(now),
            }
            .insert(&db)
            .await
            .unwrap();
        }

        finalize_chapter_status(&db, "c_ir_ok")
            .await
            .expect("finalize full IR chapter");

        let ch_ok = chapters::Entity::find_by_id("c_ir_ok")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ch_ok.translation_status, chapter_status::TRANSLATED);
        assert_eq!(ch_ok.translated_title.as_deref(), Some("第一章 破晓"));
        assert_eq!(
            ch_ok.translation_text,
            "第一章 破晓\n\n第一段重点内容。\n\n第二段正文。"
        );
        assert!(!ch_ok.translation_doc_json.contains("<script"));

        let out_ok: ChapterTranslationOutput =
            serde_json::from_str(&ch_ok.translation_doc_json).expect("valid translation_doc_json");
        assert_eq!(out_ok.pipeline_name, "bootstrap_qa");
        assert_eq!(out_ok.translated_title.as_deref(), Some("第一章 破晓"));
        assert_eq!(out_ok.spans.len(), 3);
        assert_eq!((out_ok.spans[0].start_block, out_ok.spans[0].end_block), (0, 0));
        assert_eq!(out_ok.spans[0].outputs, vec!["第一章 <em>破晓</em>"]);
        assert_eq!((out_ok.spans[1].start_block, out_ok.spans[1].end_block), (1, 1));
        assert_eq!(out_ok.spans[1].outputs, vec!["第一段<strong>重点</strong>内容。"]);
        assert_eq!((out_ok.spans[2].start_block, out_ok.spans[2].end_block), (4, 4));
        assert_eq!(out_ok.spans[2].outputs, vec!["第二段正文。"]);
        assert_eq!(
            out_ok.footnotes.get("fn_1").map(String::as_str),
            Some("注：<em>破晓</em>指清晨。"),
            "source_doc footnotes must be passed through and sanitized"
        );

        // Part B: partial qa_failed IR chapter with 1 failed/empty section still persists translated blocks
        chapters::ActiveModel {
            id: Set("c_ir_partial".into()),
            novel_id: Set("n_ir".into()),
            chapter_idx: Set(1),
            title: Set(Some("Chapter 2".into())),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(plain.clone()),
            normalized_text: Set(plain.clone()),
            source_doc_json: Set(source_doc_json),
            source_text_scalar_count: Set(plain.chars().count() as i64),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::TRANSLATING.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        for (sid, sidx, status, text) in [
            ("s_p_0", 0i64, chapter_section_status::TRANSLATED, "第二章"),
            ("s_p_1", 1i64, chapter_section_status::FAILED, ""),
            ("s_p_4", 4i64, chapter_section_status::TRANSLATED, "幸存段落。"),
        ] {
            chapter_sections::ActiveModel {
                id: Set(sid.into()),
                chapter_id: Set("c_ir_partial".into()),
                novel_id: Set("n_ir".into()),
                section_idx: Set(sidx),
                source_text_scalar_start: Set(0),
                source_text_scalar_end: Set(0),
                source_text: Set("src".into()),
                source_text_scalar_count: Set(3),
                status: Set("active".into()),
                translation_text: Set(text.into()),
                translation_status: Set(status.into()),
                created_at: Set(now),
            }
            .insert(&db)
            .await
            .unwrap();
        }

        finalize_chapter_status(&db, "c_ir_partial")
            .await
            .expect("finalize partial IR chapter");

        let ch_partial = chapters::Entity::find_by_id("c_ir_partial")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ch_partial.translation_status, chapter_status::QA_FAILED);
        assert_eq!(ch_partial.translated_title.as_deref(), Some("第二章"));
        assert_eq!(ch_partial.translation_text, "第二章\n\n幸存段落。");
        let out_partial: ChapterTranslationOutput =
            serde_json::from_str(&ch_partial.translation_doc_json)
                .expect("valid partial translation_doc_json");
        assert_eq!(out_partial.spans.len(), 2);
        assert_eq!(
            (out_partial.spans[0].start_block, out_partial.spans[0].end_block),
            (0, 0)
        );
        assert_eq!(
            (out_partial.spans[1].start_block, out_partial.spans[1].end_block),
            (4, 4)
        );
        assert_eq!(
            out_partial.footnotes.get("fn_1").map(String::as_str),
            Some("注：<em>破晓</em>指清晨。")
        );

        // Part C: section whose translation is only <script> (no visible text after sanitize)
        // is omitted cleanly from spans without failing validation; and non-block section_idx
        // falls back to legacy plain-text persistence.
        chapters::ActiveModel {
            id: Set("c_ir_script_only".into()),
            novel_id: Set("n_ir".into()),
            chapter_idx: Set(2),
            title: Set(Some("Chapter 2b".into())),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(plain.clone()),
            normalized_text: Set(plain.clone()),
            source_doc_json: Set(serde_json::to_string(&source_doc).unwrap()),
            source_text_scalar_count: Set(plain.chars().count() as i64),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::TRANSLATING.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        for (sid, sidx, text) in [
            ("s_so_0", 0i64, "第三章"),
            ("s_so_1", 1i64, "<script>alert(1)</script>"),
            ("s_so_4", 4i64, "正常正文。"),
        ] {
            chapter_sections::ActiveModel {
                id: Set(sid.into()),
                chapter_id: Set("c_ir_script_only".into()),
                novel_id: Set("n_ir".into()),
                section_idx: Set(sidx),
                source_text_scalar_start: Set(0),
                source_text_scalar_end: Set(0),
                source_text: Set("src".into()),
                source_text_scalar_count: Set(3),
                status: Set("active".into()),
                translation_text: Set(text.into()),
                translation_status: Set(chapter_section_status::TRANSLATED.into()),
                created_at: Set(now),
            }
            .insert(&db)
            .await
            .unwrap();
        }

        finalize_chapter_status(&db, "c_ir_script_only")
            .await
            .expect("script-only section should be omitted cleanly");
        let ch_so = chapters::Entity::find_by_id("c_ir_script_only")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let out_so: ChapterTranslationOutput =
            serde_json::from_str(&ch_so.translation_doc_json).expect("valid doc json");
        assert_eq!(out_so.spans.len(), 2);
        assert_eq!((out_so.spans[0].start_block, out_so.spans[0].end_block), (0, 0));
        assert_eq!((out_so.spans[1].start_block, out_so.spans[1].end_block), (4, 4));
        assert_eq!(ch_so.translation_text, "第三章\n\n正常正文。");

        chapters::ActiveModel {
            id: Set("c_ir_legacy_idx".into()),
            novel_id: Set("n_ir".into()),
            chapter_idx: Set(3),
            title: Set(Some("Chapter 3".into())),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(plain.clone()),
            normalized_text: Set(plain.clone()),
            source_doc_json: Set(serde_json::to_string(&source_doc).unwrap()),
            source_text_scalar_count: Set(plain.chars().count() as i64),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::TRANSLATING.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        // idx=2 points to SceneBreak (non-translatable) → falls back to legacy join
        for (sid, sidx, text) in [("s_leg_0", 0i64, "段零"), ("s_leg_2", 2i64, "段二")] {
            chapter_sections::ActiveModel {
                id: Set(sid.into()),
                chapter_id: Set("c_ir_legacy_idx".into()),
                novel_id: Set("n_ir".into()),
                section_idx: Set(sidx),
                source_text_scalar_start: Set(0),
                source_text_scalar_end: Set(0),
                source_text: Set("src".into()),
                source_text_scalar_count: Set(3),
                status: Set("active".into()),
                translation_text: Set(text.into()),
                translation_status: Set(chapter_section_status::TRANSLATED.into()),
                created_at: Set(now),
            }
            .insert(&db)
            .await
            .unwrap();
        }

        finalize_chapter_status(&db, "c_ir_legacy_idx")
            .await
            .expect("finalize legacy-idx chapter should fall back cleanly");
        let ch_leg = chapters::Entity::find_by_id("c_ir_legacy_idx")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ch_leg.translation_status, chapter_status::TRANSLATED);
        assert_eq!(ch_leg.translation_text, "段零\n\n段二");
        assert!(ch_leg.translation_doc_json.is_empty());
    }

    #[tokio::test]
    async fn resume_selected_chapters_skips_illustration_meta_and_skipped_chapters() {
        use super::Orchestrator;
        use crate::test_support::dummy_llm_and_config;
        use tokio_util::sync::CancellationToken;

        let db = setup_test_db().await;
        let now = chrono::Utc::now().timestamp();
        novels::ActiveModel {
            id: Set("n_orch_skip".into()),
            user_id: Set("u".into()),
            folder_id: Set(None),
            title: Set("Skip Novel".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("skip.epub".into()),
            storage_path: Set("skip".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        }
        .insert(&db)
        .await
        .unwrap();

        let cases = [
            ("c_illus", 0, chapter_kind::ILLUSTRATION, chapter_status::SKIPPED),
            ("c_meta", 1, chapter_kind::META, chapter_status::SKIPPED),
            ("c_story_skip", 2, chapter_kind::STORY, chapter_status::SKIPPED),
            ("c_story_done", 3, chapter_kind::STORY, chapter_status::TRANSLATED),
            ("c_illus_unmarked", 4, chapter_kind::ILLUSTRATION, chapter_status::NO_TRANSLATE),
        ];
        for (cid, idx, kind, status) in cases {
            chapters::ActiveModel {
                id: Set(cid.into()),
                novel_id: Set("n_orch_skip".into()),
                chapter_idx: Set(idx),
                title: Set(Some(cid.into())),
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

        let (llm, cfg) = dummy_llm_and_config();
        let orch = Orchestrator::new(db.clone(), llm, cfg, BootstrapQaParams::default().translation_segment_size);
        orch.resume_selected_chapters("n_orch_skip", None, CancellationToken::new())
            .await
            .expect("resume_selected_chapters should skip all non-story/skipped/translated chapters");

        for (cid, _, _, expected_status) in cases {
            let ch = chapters::Entity::find_by_id(cid)
                .one(&db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                ch.translation_status, expected_status,
                "chapter {cid} status should remain unchanged"
            );
        }
    }

    #[tokio::test]
    async fn finalize_chapter_status_handles_zero_sections_for_ir_and_legacy() {
        use crate::contract::ChapterTranslationOutput;
        use common::doc_ir::{
            ChapterDocument, ChapterKind, DocBlock, IllustrationLayout, SceneBreakStyle,
        };
        use std::collections::BTreeMap;

        let db = setup_test_db().await;
        let now = chrono::Utc::now().timestamp();
        novels::ActiveModel {
            id: Set("n_zero_sec".into()),
            user_id: Set("u".into()),
            folder_id: Set(None),
            title: Set("Zero Sec Novel".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("z.epub".into()),
            storage_path: Set("z".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        }
        .insert(&db)
        .await
        .unwrap();

        let non_empty_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![DocBlock::Paragraph {
                idx: 0,
                text: "尚待初始化的正文。".into(),
                quote_group: None,
            }],
            BTreeMap::new(),
        );
        let empty_blocks_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::SceneBreak {
                    idx: 0,
                    style: SceneBreakStyle::Ornament,
                },
                DocBlock::Illustration {
                    idx: 1,
                    asset: "fig.jpg".into(),
                    width: Some(800),
                    height: Some(600),
                    layout: IllustrationLayout::FullPage,
                    caption: None,
                },
            ],
            BTreeMap::new(),
        );

        let seed_ch = |id: &'static str, idx: i64, src: String, doc_json: String| {
            let db = db.clone();
            async move {
                chapters::ActiveModel {
                    id: Set(id.into()),
                    novel_id: Set("n_zero_sec".into()),
                    chapter_idx: Set(idx),
                    title: Set(Some(id.into())),
                    translated_title: Set(None),
                    chapter_kind: Set(chapter_kind::STORY.into()),
                    source_text: Set(src.clone()),
                    normalized_text: Set(src),
                    source_doc_json: Set(doc_json),
                    source_text_scalar_count: Set(0),
                    summary: Set(None),
                    translation_text: Set(String::new()),
                    translation_doc_json: Set(String::new()),
                    translation_status: Set(chapter_status::TRANSLATING.into()),
                }
                .insert(&db)
                .await
                .unwrap();
            }
        };

        // 1. Uninitialized IR chapter (has translatable block, 0 sections) → NO_TRANSLATE
        seed_ch(
            "c_ir_uninit",
            0,
            non_empty_doc.to_plain_text(),
            serde_json::to_string(&non_empty_doc).unwrap(),
        )
        .await;
        finalize_chapter_status(&db, "c_ir_uninit").await.unwrap();
        let c1 = chapters::Entity::find_by_id("c_ir_uninit")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(c1.translation_status, chapter_status::NO_TRANSLATE);
        assert!(c1.translation_doc_json.is_empty());

        // 2. 0-translatable-block IR chapter (0 sections) → TRANSLATED with empty spans: []
        seed_ch(
            "c_ir_empty",
            1,
            String::new(),
            serde_json::to_string(&empty_blocks_doc).unwrap(),
        )
        .await;
        finalize_chapter_status(&db, "c_ir_empty").await.unwrap();
        let c2 = chapters::Entity::find_by_id("c_ir_empty")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(c2.translation_status, chapter_status::TRANSLATED);
        let out2: ChapterTranslationOutput =
            serde_json::from_str(&c2.translation_doc_json).expect("valid empty output");
        assert!(out2.spans.is_empty());

        // 3. Uninitialized legacy chapter (non-empty text, 0 sections) → NO_TRANSLATE
        seed_ch("c_leg_uninit", 2, "老章节原文内容。".into(), String::new()).await;
        finalize_chapter_status(&db, "c_leg_uninit").await.unwrap();
        let c3 = chapters::Entity::find_by_id("c_leg_uninit")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(c3.translation_status, chapter_status::NO_TRANSLATE);

        // 4. Genuinely empty legacy chapter (0 sections) → TRANSLATED
        seed_ch("c_leg_empty", 3, "   ".into(), String::new()).await;
        finalize_chapter_status(&db, "c_leg_empty").await.unwrap();
        let c4 = chapters::Entity::find_by_id("c_leg_empty")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(c4.translation_status, chapter_status::TRANSLATED);
        assert_eq!(c4.translation_text, "");
    }

    #[tokio::test]
    async fn finalize_chapter_status_enforces_bijection_and_filters_untranslated_sections() {
        use crate::contract::ChapterTranslationOutput;
        use common::doc_ir::{ChapterDocument, ChapterKind, DocBlock, SceneBreakStyle};
        use std::collections::BTreeMap;

        let db = setup_test_db().await;
        let now = chrono::Utc::now().timestamp();
        novels::ActiveModel {
            id: Set("n_biject".into()),
            user_id: Set("u".into()),
            folder_id: Set(None),
            title: Set("Biject Novel".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("b.epub".into()),
            storage_path: Set("b".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        }
        .insert(&db)
        .await
        .unwrap();

        // 3 translatable blocks: idx 0, 1, 3 (idx 2 is SceneBreak)
        let source_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "Title".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "Para 1".into(),
                    quote_group: None,
                },
                DocBlock::SceneBreak {
                    idx: 2,
                    style: SceneBreakStyle::Ornament,
                },
                DocBlock::Paragraph {
                    idx: 3,
                    text: "Para 2".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        let doc_json = serde_json::to_string(&source_doc).unwrap();
        let plain = source_doc.to_plain_text();

        let seed_ch = |id: &'static str, idx: i64, json: String| {
            let db = db.clone();
            let plain = plain.clone();
            async move {
                chapters::ActiveModel {
                    id: Set(id.into()),
                    novel_id: Set("n_biject".into()),
                    chapter_idx: Set(idx),
                    title: Set(Some("Title".into())),
                    translated_title: Set(None),
                    chapter_kind: Set(chapter_kind::STORY.into()),
                    source_text: Set(plain.clone()),
                    normalized_text: Set(plain),
                    source_doc_json: Set(json),
                    source_text_scalar_count: Set(0),
                    summary: Set(None),
                    translation_text: Set(String::new()),
                    translation_doc_json: Set(String::new()),
                    translation_status: Set(chapter_status::TRANSLATING.into()),
                }
                .insert(&db)
                .await
                .unwrap();
            }
        };

        let seed_sec = |sid: &'static str, cid: &'static str, sidx: i64, status: &'static str, text: &'static str| {
            let db = db.clone();
            async move {
                chapter_sections::ActiveModel {
                    id: Set(sid.into()),
                    chapter_id: Set(cid.into()),
                    novel_id: Set("n_biject".into()),
                    section_idx: Set(sidx),
                    source_text_scalar_start: Set(0),
                    source_text_scalar_end: Set(0),
                    source_text: Set("src".into()),
                    source_text_scalar_count: Set(3),
                    status: Set("active".into()),
                    translation_text: Set(text.into()),
                    translation_status: Set(status.into()),
                    created_at: Set(now),
                }
                .insert(&db)
                .await
                .unwrap();
            }
        };

        // 1. Subset-only legacy sections (0, 1 on 3-block doc {0, 1, 3}) → NOT bijection → legacy fallback
        seed_ch("c_subset", 0, doc_json.clone()).await;
        seed_sec("ss0", "c_subset", 0, chapter_section_status::TRANSLATED, "旧切分段0").await;
        seed_sec("ss1", "c_subset", 1, chapter_section_status::TRANSLATED, "旧切分段1").await;
        finalize_chapter_status(&db, "c_subset").await.unwrap();
        let ch_sub = chapters::Entity::find_by_id("c_subset").one(&db).await.unwrap().unwrap();
        assert_eq!(ch_sub.translation_status, chapter_status::TRANSLATED);
        assert_eq!(ch_sub.translation_text, "旧切分段0\n\n旧切分段1");
        assert!(ch_sub.translation_doc_json.is_empty());

        // 2. Duplicate section_idx (0, 0, 1, 3 on {0, 1, 3}) → legacy fallback
        seed_ch("c_dup", 1, doc_json.clone()).await;
        seed_sec("sd0a", "c_dup", 0, chapter_section_status::TRANSLATED, "重复A").await;
        seed_sec("sd0b", "c_dup", 0, chapter_section_status::TRANSLATED, "重复B").await;
        seed_sec("sd1", "c_dup", 1, chapter_section_status::TRANSLATED, "段1").await;
        seed_sec("sd3", "c_dup", 3, chapter_section_status::TRANSLATED, "段3").await;
        finalize_chapter_status(&db, "c_dup").await.unwrap();
        let ch_dup = chapters::Entity::find_by_id("c_dup").one(&db).await.unwrap().unwrap();
        assert!(ch_dup.translation_doc_json.is_empty());
        assert_eq!(ch_dup.translation_status, chapter_status::TRANSLATED);

        // 3. Partial qa_failed IR chapter drops stale text on FAILED & NO_TRANSLATE sections
        seed_ch("c_stale_ir", 2, doc_json.clone()).await;
        seed_sec("si0", "c_stale_ir", 0, chapter_section_status::TRANSLATED, "标题译文").await;
        seed_sec("si1", "c_stale_ir", 1, chapter_section_status::FAILED, "失败残留脏文本").await;
        seed_sec("si3", "c_stale_ir", 3, chapter_section_status::NO_TRANSLATE, "未翻残留脏文本").await;
        finalize_chapter_status(&db, "c_stale_ir").await.unwrap();
        let ch_stale = chapters::Entity::find_by_id("c_stale_ir").one(&db).await.unwrap().unwrap();
        assert_eq!(ch_stale.translation_status, chapter_status::QA_FAILED);
        assert_eq!(ch_stale.translation_text, "标题译文");
        assert!(!ch_stale.translation_doc_json.contains("失败残留脏文本"));
        assert!(!ch_stale.translation_doc_json.contains("未翻残留脏文本"));
        let out_stale: ChapterTranslationOutput =
            serde_json::from_str(&ch_stale.translation_doc_json).unwrap();
        assert_eq!(out_stale.spans.len(), 1);
        assert_eq!((out_stale.spans[0].start_block, out_stale.spans[0].end_block), (0, 0));

        // 4. All-FAILED IR chapter (even with stale text) persists spans: [] cleanly
        seed_ch("c_all_fail", 3, doc_json).await;
        seed_sec("sf0", "c_all_fail", 0, chapter_section_status::FAILED, "脏0").await;
        seed_sec("sf1", "c_all_fail", 1, chapter_section_status::FAILED, "脏1").await;
        seed_sec("sf3", "c_all_fail", 3, chapter_section_status::FAILED, "脏3").await;
        finalize_chapter_status(&db, "c_all_fail").await.unwrap();
        let ch_af = chapters::Entity::find_by_id("c_all_fail").one(&db).await.unwrap().unwrap();
        assert_eq!(ch_af.translation_status, chapter_status::QA_FAILED);
        assert_eq!(ch_af.translation_text, "");
        let out_af: ChapterTranslationOutput =
            serde_json::from_str(&ch_af.translation_doc_json).unwrap();
        assert!(out_af.spans.is_empty());

        // 5. Legacy chapter also drops stale text on FAILED section
        seed_ch("c_stale_leg", 4, String::new()).await;
        seed_sec("sl0", "c_stale_leg", 0, chapter_section_status::TRANSLATED, "合法译文").await;
        seed_sec("sl1", "c_stale_leg", 1, chapter_section_status::FAILED, "旧失败脏文本").await;
        finalize_chapter_status(&db, "c_stale_leg").await.unwrap();
        let ch_sl = chapters::Entity::find_by_id("c_stale_leg").one(&db).await.unwrap().unwrap();
        assert_eq!(ch_sl.translation_status, chapter_status::QA_FAILED);
        assert_eq!(ch_sl.translation_text, "合法译文");
    }
}
