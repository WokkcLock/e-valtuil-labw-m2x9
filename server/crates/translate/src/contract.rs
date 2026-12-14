//! 翻译流水线统一输入/输出契约与守门落库器。
//!
//! `translate` crate 的根目录放契约与基础设施，`pipelines/` 下每个目录是一条独立流水线。
//! 任何 [`TranslationPipeline`](crate::pipeline::TranslationPipeline) 实现、评测器（`bench`）与
//! 阅读器消费端共享此文件：
//!
//! # 前向契约（原文 → 流水线输入）
//! - [`resolve_chapter_source_doc`]：把 `chapters` 行还原为 [`ChapterDocument`]（无 `source_doc_json`
//!   的老章节走纯文本兼容解析）。
//! - [`load_story_chapters`] / [`load_pending_story_chapters`]：按 `chapter_idx` 升序列出 story 章节，
//!   后者再排除 `skipped` / `translated`。
//! - [`ChapterTranslationInput::from_doc`]：把文档按结构锚点（标题、场景分隔、插画、引文组）划分为
//!   [`AnchorGroup`]，同组内允许自由合段/拆段，跨组禁止合并；
//!   [`ChapterTranslationInput::iter_blocks`] 给出块粒度的可译单元。
//! - [`load_user_glossary_rows`]：读取用户手工维护的术语行，术语表接口与各流水线共用同一范围规则。
//!
//! # 后向契约（流水线输出 → 数据库）
//! - [`ChapterTranslationOutput`] 通过有序不重叠的 [`TranslationSpan`] 描述译文块映射，
//!   [`validate_and_sanitize_output`] / [`persist_chapter_translation`] 在落库前强制校验并清洗行内微标记，
//!   写入 `chapters.translated_title` / `translation_doc_json` / `translation_text` / `translation_status`。
//! - 流水线私有中间态只写 `pipeline_states`（见 `common::pipeline_state::PipelineStateStore`），
//!   按 `(pipeline_name, scope_type, scope_id, state_key)` 隔离；最终译文一律经 `chapters` 落库。
//! - `chapter_sections` 是 `bootstrap_qa` 的私有表，其他流水线不得读写。
//!
//! # 任务契约
//! - [`report_job_progress`]：把进度写到 `translation_jobs`（job 不存在时安全 no-op）。
//! - [`set_job_status`]：流水线进入新阶段（预分析 / 翻译）时更新任务状态，不覆盖已结束的任务。
//! - [`mark_job_done`]：全部章节结算后把 job 标为 `done`（不覆盖已 `cancelled` / `failed` 的任务）。
//! - [`clear_novel_translation`]：整本重译前清空公共译文；流水线私有状态由流水线自己清。
//! - 取消协作：在关键检查点检查 `ctx.cancel.is_cancelled()`，被取消时提交已完成部分后尽快安全退出。

use std::collections::BTreeMap;

use common::constants::{
    chapter_kind, chapter_status, glossary_origin, glossary_scope_type, glossary_status,
    premium_job_status,
};
use common::doc_ir::{
    ChapterDocument, DOC_IR_SCHEMA_VERSION, DocBlock, is_safe_fn_id, sanitize_micro_markup,
    strip_micro_markup,
};
use common::entities::{chapters, glossary_entries, translation_jobs};
use common::error::{AppError, AppResult};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QueryOrder,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranslatableRole {
    Heading(u8),
    Paragraph,
    IllustrationCaption,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslatableBlock {
    pub block_idx: u32,
    pub role: TranslatableRole,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorGroup {
    pub group_idx: u32,
    pub quote_group: Option<u32>,
    pub blocks: Vec<TranslatableBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterTranslationInput {
    pub chapter_id: String,
    pub chapter_idx: usize,
    pub title: Option<String>,
    pub anchor_groups: Vec<AnchorGroup>,
    pub footnotes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationSpan {
    pub start_block: u32,
    pub end_block: u32,
    pub outputs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterTranslationOutput {
    pub schema_version: u32,
    pub pipeline_name: String,
    pub translated_title: Option<String>,
    pub spans: Vec<TranslationSpan>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub footnotes: BTreeMap<String, String>,
}

/// 去掉行内标记后还有没有可见文字。空白译文在两条流水线里都算「没有译文」。
pub(crate) fn has_visible_text(text: &str) -> bool {
    !strip_micro_markup(text).trim().is_empty()
}

fn push_group(
    anchor_groups: &mut Vec<AnchorGroup>,
    quote_group: Option<u32>,
    blocks: Vec<TranslatableBlock>,
) {
    if blocks.is_empty() {
        return;
    }
    let group_idx = u32::try_from(anchor_groups.len()).unwrap_or(u32::MAX);
    anchor_groups.push(AnchorGroup {
        group_idx,
        quote_group,
        blocks,
    });
}

impl ChapterTranslationInput {
    pub fn from_doc(
        chapter_id: impl Into<String>,
        chapter_idx: usize,
        title: Option<String>,
        doc: &ChapterDocument,
    ) -> Self {
        let mut anchor_groups: Vec<AnchorGroup> = Vec::new();
        let mut open_para: Option<(Option<u32>, Vec<TranslatableBlock>)> = None;

        let flush_open_para = |anchor_groups: &mut Vec<AnchorGroup>,
                               open_para: &mut Option<(Option<u32>, Vec<TranslatableBlock>)>| {
            if let Some((quote_group, blocks)) = open_para.take() {
                push_group(anchor_groups, quote_group, blocks);
            }
        };

        for block in &doc.blocks {
            match block {
                DocBlock::SceneBreak { .. } => {
                    flush_open_para(&mut anchor_groups, &mut open_para);
                }
                DocBlock::Illustration { idx, caption, .. } => {
                    flush_open_para(&mut anchor_groups, &mut open_para);
                    if let Some(cap) = caption
                        && has_visible_text(cap)
                    {
                        push_group(
                            &mut anchor_groups,
                            None,
                            vec![TranslatableBlock {
                                block_idx: *idx,
                                role: TranslatableRole::IllustrationCaption,
                                text: cap.clone(),
                            }],
                        );
                    }
                }
                DocBlock::Heading { idx, level, text } => {
                    flush_open_para(&mut anchor_groups, &mut open_para);
                    if has_visible_text(text) {
                        push_group(
                            &mut anchor_groups,
                            None,
                            vec![TranslatableBlock {
                                block_idx: *idx,
                                role: TranslatableRole::Heading(*level),
                                text: text.clone(),
                            }],
                        );
                    }
                }
                DocBlock::Paragraph {
                    idx,
                    text,
                    quote_group,
                } => {
                    if !has_visible_text(text) {
                        // 空段落不可翻译，关闭当前连续段落组，确保每个 AnchorGroup 的 block_idx 严格连续，
                        // 避免组内合段 span 跨越不可翻译块而被守门器拒绝。
                        flush_open_para(&mut anchor_groups, &mut open_para);
                        continue;
                    }
                    if open_para
                        .as_ref()
                        .is_some_and(|(cur_qg, _)| cur_qg != quote_group)
                    {
                        flush_open_para(&mut anchor_groups, &mut open_para);
                    }
                    let tb = TranslatableBlock {
                        block_idx: *idx,
                        role: TranslatableRole::Paragraph,
                        text: text.clone(),
                    };
                    match open_para.as_mut() {
                        Some((_, blocks)) => blocks.push(tb),
                        None => open_para = Some((*quote_group, vec![tb])),
                    }
                }
            }
        }
        flush_open_para(&mut anchor_groups, &mut open_para);

        Self {
            chapter_id: chapter_id.into(),
            chapter_idx,
            title,
            anchor_groups,
            footnotes: doc.footnotes.clone(),
        }
    }

    pub fn iter_blocks(&self) -> impl Iterator<Item = &TranslatableBlock> {
        self.anchor_groups.iter().flat_map(|g| g.blocks.iter())
    }
}

impl ChapterTranslationOutput {
    pub fn from_one_to_one(
        pipeline_name: impl Into<String>,
        translated_title: Option<String>,
        block_translations: BTreeMap<u32, String>,
        footnotes: BTreeMap<String, String>,
    ) -> Self {
        let spans = block_translations
            .into_iter()
            .map(|(idx, text)| TranslationSpan {
                start_block: idx,
                end_block: idx,
                outputs: vec![text],
            })
            .collect();
        Self {
            schema_version: DOC_IR_SCHEMA_VERSION,
            pipeline_name: pipeline_name.into(),
            translated_title,
            spans,
            footnotes,
        }
    }
}

pub fn resolve_chapter_source_doc(chapter: &chapters::Model) -> AppResult<ChapterDocument> {
    if chapter.source_doc_json.trim().is_empty() {
        let text = if !chapter.normalized_text.trim().is_empty() {
            chapter.normalized_text.as_str()
        } else {
            chapter.source_text.as_str()
        };
        let doc = ChapterDocument::from_legacy_plain_text(chapter.title.as_deref(), text);
        doc.validate_invariants().map_err(|err| {
            AppError::Internal(anyhow::anyhow!(
                "legacy source_doc invariant error for chapter {}: {err}",
                chapter.id
            ))
        })?;
        return Ok(doc);
    }

    let doc: ChapterDocument = serde_json::from_str(&chapter.source_doc_json).map_err(|err| {
        AppError::Internal(anyhow::anyhow!(
            "failed to deserialize source_doc_json for chapter {}: {err}",
            chapter.id
        ))
    })?;
    doc.validate_invariants().map_err(|err| {
        AppError::Internal(anyhow::anyhow!(
            "invalid source_doc invariants for chapter {}: {err}",
            chapter.id
        ))
    })?;
    Ok(doc)
}

pub fn validate_and_sanitize_output(
    source_doc: &ChapterDocument,
    mut output: ChapterTranslationOutput,
) -> AppResult<(ChapterTranslationOutput, String)> {
    source_doc.validate_invariants().map_err(|err| {
        AppError::Internal(anyhow::anyhow!("invalid source_doc invariants: {err}"))
    })?;

    if output.schema_version != DOC_IR_SCHEMA_VERSION {
        return Err(AppError::BadRequest(format!(
            "unsupported translation output schema_version: {}",
            output.schema_version
        )));
    }

    let trimmed_pipeline = output.pipeline_name.trim();
    if trimmed_pipeline.is_empty() {
        return Err(AppError::BadRequest(
            "translation output pipeline_name must not be empty".into(),
        ));
    }
    if trimmed_pipeline.len() != output.pipeline_name.len() {
        output.pipeline_name = trimmed_pipeline.to_owned();
    }

    let input = ChapterTranslationInput::from_doc("", 0, None, source_doc);
    let mut block_to_group: BTreeMap<u32, u32> = BTreeMap::new();
    for group in &input.anchor_groups {
        for block in &group.blocks {
            block_to_group.insert(block.block_idx, group.group_idx);
        }
    }

    let mut prev_end: Option<u32> = None;
    for span in &mut output.spans {
        if span.start_block > span.end_block {
            return Err(AppError::BadRequest(format!(
                "invalid translation span range: start_block {} > end_block {}",
                span.start_block, span.end_block
            )));
        }
        let end_usize = usize::try_from(span.end_block).map_err(|_| {
            AppError::BadRequest(format!(
                "translation span end_block {} exceeds platform index range",
                span.end_block
            ))
        })?;
        if end_usize >= source_doc.blocks.len() {
            return Err(AppError::BadRequest(format!(
                "translation span end_block {} out of range (blocks len = {})",
                span.end_block,
                source_doc.blocks.len()
            )));
        }
        if let Some(pe) = prev_end
            && span.start_block <= pe
        {
            return Err(AppError::BadRequest(format!(
                "translation spans must be strictly ascending and non-overlapping: {}..={} follows end {pe}",
                span.start_block, span.end_block
            )));
        }

        let mut expected_group: Option<u32> = None;
        for bidx in span.start_block..=span.end_block {
            let Some(&group_idx) = block_to_group.get(&bidx) else {
                return Err(AppError::BadRequest(format!(
                    "translation span {}..={} covers non-translatable block {}",
                    span.start_block, span.end_block, bidx
                )));
            };
            match expected_group {
                None => expected_group = Some(group_idx),
                Some(g) if g == group_idx => {}
                Some(g) => {
                    return Err(AppError::BadRequest(format!(
                        "translation span {}..={} crosses anchor group boundary at block {} (group {} -> {})",
                        span.start_block, span.end_block, bidx, g, group_idx
                    )));
                }
            }
        }
        prev_end = Some(span.end_block);

        for item in &mut span.outputs {
            *item = sanitize_micro_markup(item.trim()).trim().to_owned();
        }
        span.outputs.retain(|item| has_visible_text(item));
        if span.outputs.is_empty() {
            return Err(AppError::BadRequest(format!(
                "translation span {}..={} must contain at least one non-empty visible output",
                span.start_block, span.end_block
            )));
        }
    }

    output.translated_title = output.translated_title.take().and_then(|t| {
        let plain = strip_micro_markup(t.trim());
        let trimmed = plain.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    });

    if output.translated_title.is_none()
        && matches!(
            source_doc.blocks.first(),
            Some(DocBlock::Heading {
                idx: 0,
                level: 1 | 2,
                ..
            })
        )
        && let Some(first_span) = output.spans.first()
        && first_span.start_block == 0
        && first_span.end_block == 0
        && let Some(first_line) = first_span.outputs.first()
    {
        let plain = strip_micro_markup(first_line);
        let trimmed = plain.trim();
        if !trimmed.is_empty() {
            output.translated_title = Some(trimmed.to_owned());
        }
    }

    for (fn_id, value) in &mut output.footnotes {
        if !is_safe_fn_id(fn_id) {
            return Err(AppError::BadRequest(format!(
                "invalid footnote id: {fn_id:?}"
            )));
        }
        *value = sanitize_micro_markup(value.trim()).trim().to_owned();
    }
    output.footnotes.retain(|_, value| has_visible_text(value));

    let plain_paragraphs: Vec<String> = output
        .spans
        .iter()
        .flat_map(|span| span.outputs.iter())
        .filter_map(|p| {
            let plain = strip_micro_markup(p);
            let trimmed = plain.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        })
        .collect();
    let plain_text = plain_paragraphs.join("\n\n");

    Ok((output, plain_text))
}

pub async fn persist_chapter_translation(
    db: &DatabaseConnection,
    chapter_id: &str,
    source_doc: &ChapterDocument,
    output: ChapterTranslationOutput,
    status: &str,
) -> AppResult<()> {
    let status = status.trim();
    if status.is_empty() {
        return Err(AppError::BadRequest(
            "chapter translation status must not be empty".into(),
        ));
    }

    let (sanitized_output, translation_text) = validate_and_sanitize_output(source_doc, output)?;
    let translation_doc_json = serde_json::to_string(&sanitized_output).map_err(|err| {
        AppError::Internal(anyhow::anyhow!(
            "failed to serialize ChapterTranslationOutput for chapter {chapter_id}: {err}"
        ))
    })?;

    let chapter = chapters::Entity::find_by_id(chapter_id)
        .one(db)
        .await?
        .ok_or_else(|| AppError::NotFound("chapter".into()))?;

    let mut active: chapters::ActiveModel = chapter.into();
    if let Some(title) = sanitized_output.translated_title {
        active.translated_title = Set(Some(title));
    }
    active.translation_doc_json = Set(translation_doc_json);
    active.translation_text = Set(translation_text);
    active.translation_status = Set(status.to_owned());
    active.update(db).await?;
    Ok(())
}

pub async fn report_job_progress(
    db: &DatabaseConnection,
    job_id: &str,
    progress_done: i64,
    progress_total: i64,
    progress_unit: &str,
) -> AppResult<()> {
    let total = progress_total.max(0);
    let done = progress_done.clamp(0, total);
    let unit = match progress_unit.trim() {
        "" => "block",
        u => u,
    };
    let now = chrono::Utc::now().timestamp();
    translation_jobs::Entity::update_many()
        .col_expr(translation_jobs::Column::ProgressDone, Expr::value(done))
        .col_expr(translation_jobs::Column::ProgressTotal, Expr::value(total))
        .col_expr(translation_jobs::Column::ProgressUnit, Expr::value(unit))
        .col_expr(translation_jobs::Column::UpdatedAt, Expr::value(now))
        .filter(translation_jobs::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}

/// 更新任务所处的阶段状态（`running` / `bootstrap` / `translating`），供界面显示。
///
/// 只对还没结束的任务生效：已被取消或已结束的任务不会被流水线的阶段更新盖回去。
/// 任务不存在时安全 no-op。
pub async fn set_job_status(db: &DatabaseConnection, job_id: &str, status: &str) -> AppResult<()> {
    let status = status.trim();
    if status.is_empty() {
        return Err(AppError::BadRequest("job status must not be empty".into()));
    }
    let now = chrono::Utc::now().timestamp();
    translation_jobs::Entity::update_many()
        .col_expr(translation_jobs::Column::Status, Expr::value(status))
        .col_expr(translation_jobs::Column::UpdatedAt, Expr::value(now))
        .filter(translation_jobs::Column::Id.eq(job_id))
        .filter(translation_jobs::Column::Status.is_not_in([
            premium_job_status::CANCELLED,
            premium_job_status::FAILED,
            premium_job_status::DONE,
        ]))
        .exec(db)
        .await?;
    Ok(())
}

/// 清空某本书的公开翻译产物，让它回到「未翻译」，供整本重译前调用。
///
/// 只动 `story` 章节里非 `skipped` 的那些：状态回到 `no_translate`，整章译文、译文 IR 与译题清空。
/// 预分析产物（章节摘要、术语）不归这里管；流水线的私有中间态由各流水线的
/// [`TranslationPipeline::clear_translation_state`](crate::pipeline::TranslationPipeline::clear_translation_state) 自己清。
/// 返回受影响的章节行数。
pub async fn clear_novel_translation(db: &DatabaseConnection, novel_id: &str) -> AppResult<u64> {
    let res = chapters::Entity::update_many()
        .col_expr(
            chapters::Column::TranslationStatus,
            Expr::value(chapter_status::NO_TRANSLATE),
        )
        .col_expr(chapters::Column::TranslationText, Expr::value(""))
        .col_expr(chapters::Column::TranslationDocJson, Expr::value(""))
        .col_expr(
            chapters::Column::TranslatedTitle,
            Expr::value(None::<String>),
        )
        .filter(chapters::Column::NovelId.eq(novel_id))
        .filter(chapters::Column::ChapterKind.eq(chapter_kind::STORY))
        .filter(chapters::Column::TranslationStatus.ne(chapter_status::SKIPPED))
        .exec(db)
        .await?;
    Ok(res.rows_affected)
}

/// 列出 novel 下全部 `story` 章节（按 `chapter_idx` 升序），供流水线做前向投影。
///
/// 不过滤翻译状态：已 `skipped` / `translated` 的章节仍是上下文参考、全书术语统计等分析的语料来源。
/// 只取待翻译章节请用 [`load_pending_story_chapters`]。
pub async fn load_story_chapters(
    db: &DatabaseConnection,
    novel_id: &str,
) -> AppResult<Vec<chapters::Model>> {
    chapters::Entity::find()
        .filter(chapters::Column::NovelId.eq(novel_id))
        .filter(chapters::Column::ChapterKind.eq(chapter_kind::STORY))
        .order_by_asc(chapters::Column::ChapterIdx)
        .all(db)
        .await
        .map_err(AppError::from)
}

/// 列出 novel 下待翻译的 `story` 章节（按 `chapter_idx` 升序）。
///
/// 排除 `skipped` 与 `translated`；`no_translate` / `translating` / `qa_failed` 等都算待翻译，
/// 流水线据自己的私有状态决定哪些块真正需要送入模型。
pub async fn load_pending_story_chapters(
    db: &DatabaseConnection,
    novel_id: &str,
) -> AppResult<Vec<chapters::Model>> {
    chapters::Entity::find()
        .filter(chapters::Column::NovelId.eq(novel_id))
        .filter(chapters::Column::ChapterKind.eq(chapter_kind::STORY))
        .filter(chapters::Column::TranslationStatus.ne(chapter_status::SKIPPED))
        .filter(chapters::Column::TranslationStatus.ne(chapter_status::TRANSLATED))
        .order_by_asc(chapters::Column::ChapterIdx)
        .all(db)
        .await
        .map_err(AppError::from)
}

/// 用户手工维护的术语：来源为 `user` / `manual`，未被驳回或取代，作用域为全局或本小说。
/// 术语表接口和各流水线的运行时共用这一条规则，避免各处范围不一致。
pub async fn load_user_glossary_rows(
    db: &DatabaseConnection,
    novel_id: &str,
) -> AppResult<Vec<glossary_entries::Model>> {
    glossary_entries::Entity::find()
        .filter(
            glossary_entries::Column::Origin
                .is_in([glossary_origin::USER, glossary_origin::MANUAL]),
        )
        .filter(
            glossary_entries::Column::Status
                .is_not_in([glossary_status::REJECTED, glossary_status::SUPERSEDED]),
        )
        .filter(
            glossary_entries::Column::ScopeType
                .eq(glossary_scope_type::GLOBAL)
                .or(glossary_entries::Column::ScopeType
                    .eq(glossary_scope_type::NOVEL)
                    .and(glossary_entries::Column::ScopeId.eq(novel_id))),
        )
        .order_by_desc(glossary_entries::Column::Priority)
        .all(db)
        .await
        .map_err(AppError::from)
}

/// 把归属 `novel_id` 的指定 premium job 标记为 `done`。
///
/// 不覆盖已 `cancelled` / `failed` 的任务；流水线仅在全部章节结算且未被取消时调用。
pub async fn mark_job_done(db: &DatabaseConnection, novel_id: &str, job_id: &str) -> AppResult<()> {
    let now = chrono::Utc::now().timestamp();
    translation_jobs::Entity::update_many()
        .col_expr(
            translation_jobs::Column::Status,
            Expr::value(premium_job_status::DONE),
        )
        .col_expr(translation_jobs::Column::UpdatedAt, Expr::value(now))
        .filter(translation_jobs::Column::Id.eq(job_id))
        .filter(translation_jobs::Column::NovelId.eq(novel_id))
        .filter(translation_jobs::Column::JobKind.eq("premium"))
        .filter(
            translation_jobs::Column::Status
                .is_not_in([premium_job_status::CANCELLED, premium_job_status::FAILED]),
        )
        .exec(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{setup_test_db, uid};
    use common::constants::{chapter_kind, chapter_status, premium_job_status};
    use common::doc_ir::{ChapterKind, IllustrationLayout, SceneBreakStyle};

    fn make_chapter_model(
        id: &str,
        title: Option<&str>,
        source_text: &str,
        normalized_text: &str,
        source_doc_json: &str,
    ) -> chapters::Model {
        chapters::Model {
            id: id.into(),
            novel_id: "novel_1".into(),
            chapter_idx: 0,
            title: title.map(str::to_string),
            translated_title: None,
            chapter_kind: chapter_kind::STORY.into(),
            source_text: source_text.into(),
            normalized_text: normalized_text.into(),
            source_doc_json: source_doc_json.into(),
            source_text_scalar_count: 0,
            summary: None,
            translation_text: String::new(),
            translation_doc_json: String::new(),
            translation_status: chapter_status::NO_TRANSLATE.into(),
        }
    }

    #[test]
    fn anchor_groups_split_at_heading_illustration_caption_quote_and_scenebreak() {
        let mut footnotes = BTreeMap::new();
        footnotes.insert("fn1".into(), "<em>脚注</em>说明".into());

        let doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "第一章 <em>开幕</em>".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "普通段落一。".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "普通段落二。".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 3,
                    text: "引文组1段落A。".into(),
                    quote_group: Some(1),
                },
                DocBlock::Paragraph {
                    idx: 4,
                    text: "引文组1段落B。".into(),
                    quote_group: Some(1),
                },
                DocBlock::Paragraph {
                    idx: 5,
                    text: "引文组2段落A。".into(),
                    quote_group: Some(2),
                },
                DocBlock::SceneBreak {
                    idx: 6,
                    style: SceneBreakStyle::Ornament,
                },
                DocBlock::Paragraph {
                    idx: 7,
                    text: "场景分隔后第一段。".into(),
                    quote_group: None,
                },
                DocBlock::Illustration {
                    idx: 8,
                    asset: "fig1.jpg".into(),
                    width: Some(800),
                    height: Some(600),
                    layout: IllustrationLayout::FullPage,
                    caption: None,
                },
                DocBlock::Paragraph {
                    idx: 9,
                    text: "无图注插画后段落。".into(),
                    quote_group: None,
                },
                DocBlock::Illustration {
                    idx: 10,
                    asset: "fig2.jpg".into(),
                    width: Some(800),
                    height: Some(600),
                    layout: IllustrationLayout::Block,
                    caption: Some("<em>插画</em>说明".into()),
                },
                DocBlock::Paragraph {
                    idx: 11,
                    text: "带图注插画后段落。".into(),
                    quote_group: None,
                },
                // Whitespace/markup-only heading closes open paragraph group without emitting
                DocBlock::Heading {
                    idx: 12,
                    level: 2,
                    text: "<em>   </em>".into(),
                },
                DocBlock::Paragraph {
                    idx: 13,
                    text: "空标题后的段落。".into(),
                    quote_group: None,
                },
                // Whitespace/markup-only illustration caption closes open paragraph group without emitting
                DocBlock::Illustration {
                    idx: 14,
                    asset: "fig3.jpg".into(),
                    width: None,
                    height: None,
                    layout: IllustrationLayout::Block,
                    caption: Some("<strong> \n </strong>".into()),
                },
                DocBlock::Paragraph {
                    idx: 15,
                    text: "空图注后的段落一。".into(),
                    quote_group: None,
                },
                // Empty/markup-only paragraph is skipped and splits contiguous run so spans never bridge missing block
                DocBlock::Paragraph {
                    idx: 16,
                    text: "<em>\t </em>".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 17,
                    text: "空段落后的段落二。".into(),
                    quote_group: None,
                },
            ],
            footnotes.clone(),
        );
        doc.validate_invariants().expect("valid test doc");

        let input = ChapterTranslationInput::from_doc("ch_1", 2, Some("第一章 开幕".into()), &doc);
        assert_eq!(input.chapter_id, "ch_1");
        assert_eq!(input.chapter_idx, 2);
        assert_eq!(input.title.as_deref(), Some("第一章 开幕"));
        assert_eq!(input.footnotes, footnotes);

        assert_eq!(input.anchor_groups.len(), 11);
        for (i, g) in input.anchor_groups.iter().enumerate() {
            assert_eq!(g.group_idx, i as u32);
        }

        // Group 0: Heading(1) singleton
        assert_eq!(input.anchor_groups[0].quote_group, None);
        assert_eq!(
            input.anchor_groups[0].blocks,
            vec![TranslatableBlock {
                block_idx: 0,
                role: TranslatableRole::Heading(1),
                text: "第一章 <em>开幕</em>".into(),
            }]
        );

        // Group 1: Paragraphs 1, 2 (quote_group: None)
        assert_eq!(input.anchor_groups[1].quote_group, None);
        assert_eq!(
            input.anchor_groups[1]
                .blocks
                .iter()
                .map(|b| (b.block_idx, b.role))
                .collect::<Vec<_>>(),
            vec![
                (1, TranslatableRole::Paragraph),
                (2, TranslatableRole::Paragraph),
            ]
        );

        // Group 2: Paragraphs 3, 4 (quote_group: Some(1))
        assert_eq!(input.anchor_groups[2].quote_group, Some(1));
        assert_eq!(
            input.anchor_groups[2]
                .blocks
                .iter()
                .map(|b| b.block_idx)
                .collect::<Vec<_>>(),
            vec![3, 4]
        );

        // Group 3: Paragraph 5 (quote_group: Some(2))
        assert_eq!(input.anchor_groups[3].quote_group, Some(2));
        assert_eq!(
            input.anchor_groups[3]
                .blocks
                .iter()
                .map(|b| b.block_idx)
                .collect::<Vec<_>>(),
            vec![5]
        );

        // Group 4: Paragraph 7 (after SceneBreak 6)
        assert_eq!(input.anchor_groups[4].quote_group, None);
        assert_eq!(
            input.anchor_groups[4]
                .blocks
                .iter()
                .map(|b| b.block_idx)
                .collect::<Vec<_>>(),
            vec![7]
        );

        // Group 5: Paragraph 9 (after captionless Illustration 8)
        assert_eq!(
            input.anchor_groups[5]
                .blocks
                .iter()
                .map(|b| b.block_idx)
                .collect::<Vec<_>>(),
            vec![9]
        );

        // Group 6: IllustrationCaption 10 singleton (never merged with 9 or 11)
        assert_eq!(input.anchor_groups[6].quote_group, None);
        assert_eq!(
            input.anchor_groups[6].blocks,
            vec![TranslatableBlock {
                block_idx: 10,
                role: TranslatableRole::IllustrationCaption,
                text: "<em>插画</em>说明".into(),
            }]
        );

        // Group 7: Paragraph 11
        assert_eq!(
            input.anchor_groups[7]
                .blocks
                .iter()
                .map(|b| b.block_idx)
                .collect::<Vec<_>>(),
            vec![11]
        );

        // Group 8: Paragraph 13 (separated from 11 by empty Heading 12)
        assert_eq!(
            input.anchor_groups[8]
                .blocks
                .iter()
                .map(|b| b.block_idx)
                .collect::<Vec<_>>(),
            vec![13]
        );

        // Group 9: Paragraph 15 (separated from 13 by empty-caption Illustration 14)
        assert_eq!(
            input.anchor_groups[9]
                .blocks
                .iter()
                .map(|b| b.block_idx)
                .collect::<Vec<_>>(),
            vec![15]
        );

        // Group 10: Paragraph 17 (separated from 15 by skipped empty paragraph 16)
        assert_eq!(
            input.anchor_groups[10]
                .blocks
                .iter()
                .map(|b| b.block_idx)
                .collect::<Vec<_>>(),
            vec![17]
        );

        // Verify iter_blocks flattens all translatable blocks in strict ascending order
        let flat_indices: Vec<u32> = input.iter_blocks().map(|b| b.block_idx).collect();
        assert_eq!(flat_indices, vec![0, 1, 2, 3, 4, 5, 7, 9, 10, 11, 13, 15, 17]);

        // Empty doc.blocks produces empty anchor_groups and empty iter_blocks
        let empty_doc = ChapterDocument::new(ChapterKind::Meta, vec![], BTreeMap::new());
        let empty_input = ChapterTranslationInput::from_doc("ch_empty", 0, None, &empty_doc);
        assert!(empty_input.anchor_groups.is_empty());
        assert_eq!(empty_input.iter_blocks().count(), 0);

        // Direct Some(quote_group) -> None transition without SceneBreak splits into separate groups
        let direct_quote_exit = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "引文内段落。".into(),
                    quote_group: Some(1),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "紧随其后的普通段落。".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        let q_input = ChapterTranslationInput::from_doc(
            String::from("ch_q"),
            1,
            None,
            &direct_quote_exit,
        );
        assert_eq!(q_input.anchor_groups.len(), 2);
        assert_eq!(q_input.anchor_groups[0].quote_group, Some(1));
        assert_eq!(q_input.anchor_groups[0].blocks[0].block_idx, 0);
        assert_eq!(q_input.anchor_groups[1].quote_group, None);
        assert_eq!(q_input.anchor_groups[1].blocks[0].block_idx, 1);
    }

    #[test]
    fn from_one_to_one_builds_sorted_singleton_spans() {
        let mut map = BTreeMap::new();
        map.insert(5, "第五块".into());
        map.insert(1, "第一块".into());
        map.insert(3, "第三块".into());

        let mut footnotes = BTreeMap::new();
        footnotes.insert("fn_1".into(), "译注".into());

        let out = ChapterTranslationOutput::from_one_to_one(
            "bootstrap_qa",
            Some("第一章".into()),
            map,
            footnotes.clone(),
        );
        assert_eq!(out.schema_version, DOC_IR_SCHEMA_VERSION);
        assert_eq!(out.pipeline_name, "bootstrap_qa");
        assert_eq!(out.translated_title.as_deref(), Some("第一章"));
        assert_eq!(out.footnotes, footnotes);
        assert_eq!(
            out.spans,
            vec![
                TranslationSpan {
                    start_block: 1,
                    end_block: 1,
                    outputs: vec!["第一块".into()],
                },
                TranslationSpan {
                    start_block: 3,
                    end_block: 3,
                    outputs: vec!["第三块".into()],
                },
                TranslationSpan {
                    start_block: 5,
                    end_block: 5,
                    outputs: vec!["第五块".into()],
                },
            ]
        );

        // Empty footnotes should be omitted on serialization
        let no_fn = ChapterTranslationOutput::from_one_to_one(
            "direct",
            None,
            BTreeMap::from([(0, "段零".into())]),
            BTreeMap::new(),
        );
        let json = serde_json::to_string(&no_fn).expect("serialize");
        assert!(!json.contains("footnotes"));
        let decoded: ChapterTranslationOutput = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, no_fn);
    }

    #[test]
    fn resolve_chapter_source_doc_falls_back_to_legacy_plain_text_and_validates_json() {
        // 1. Empty source_doc_json prefers normalized_text
        let ch_norm = make_chapter_model(
            "ch_norm",
            Some("序章"),
            "旧原文",
            "序章\n\n归一化段落",
            "   ",
        );
        let doc = resolve_chapter_source_doc(&ch_norm).expect("fallback to normalized_text");
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(
            doc.blocks[0],
            DocBlock::Heading {
                idx: 0,
                level: 1,
                text: "序章".into(),
            }
        );
        assert_eq!(doc.to_plain_text(), "序章\n归一化段落");

        // 2. Empty normalized_text falls back to source_text
        let ch_src = make_chapter_model("ch_src", None, "原始段落一\n\n原始段落二", "   ", "");
        let doc_src = resolve_chapter_source_doc(&ch_src).expect("fallback to source_text");
        assert_eq!(doc_src.to_plain_text(), "原始段落一\n原始段落二");

        // 3. Valid source_doc_json is deserialized and returned directly
        let structured = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 2,
                    text: "第1話".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "<em>本文</em>".into(),
                    quote_group: Some(1),
                },
            ],
            BTreeMap::from([("fn1".into(), "注".into())]),
        );
        let json = serde_json::to_string(&structured).expect("serialize doc");
        let ch_json = make_chapter_model("ch_json", Some("ignored"), "ignored", "ignored", &json);
        let resolved = resolve_chapter_source_doc(&ch_json).expect("deserialize valid json");
        assert_eq!(resolved, structured);

        // 4. Corrupt JSON fails with AppError::Internal
        let ch_bad_json = make_chapter_model("ch_bad", None, "", "", "{not valid json");
        let err = resolve_chapter_source_doc(&ch_bad_json).expect_err("corrupt json must fail");
        assert!(matches!(err, AppError::Internal(_)));

        // 5. JSON failing validate_invariants fails with AppError::Internal
        let mut bad_doc = structured;
        bad_doc.schema_version = 99;
        let bad_inv_json = serde_json::to_string(&bad_doc).expect("serialize bad doc");
        let ch_bad_inv = make_chapter_model("ch_inv", None, "", "", &bad_inv_json);
        let err = resolve_chapter_source_doc(&ch_bad_inv).expect_err("invalid invariants must fail");
        assert!(matches!(err, AppError::Internal(_)));
    }

    #[test]
    fn validate_rejects_cross_anchor_overlapping_out_of_range_empty_and_bad_version_spans() {
        let source_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "第一章".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "段落一".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "段落二".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 3,
                    text: "引文段".into(),
                    quote_group: Some(1),
                },
                DocBlock::SceneBreak {
                    idx: 4,
                    style: SceneBreakStyle::Blank,
                },
                DocBlock::Paragraph {
                    idx: 5,
                    text: "分隔后段落".into(),
                    quote_group: None,
                },
                DocBlock::Illustration {
                    idx: 6,
                    asset: "a.jpg".into(),
                    width: Some(100),
                    height: Some(100),
                    layout: IllustrationLayout::Block,
                    caption: Some("图注".into()),
                },
                DocBlock::Illustration {
                    idx: 7,
                    asset: "b.jpg".into(),
                    width: Some(100),
                    height: Some(100),
                    layout: IllustrationLayout::FullPage,
                    caption: None,
                },
            ],
            BTreeMap::new(),
        );

        let base_output = |spans: Vec<TranslationSpan>| ChapterTranslationOutput {
            schema_version: DOC_IR_SCHEMA_VERSION,
            pipeline_name: "test_pipe".into(),
            translated_title: None,
            spans,
            footnotes: BTreeMap::new(),
        };

        // Invalid source_doc invariants -> AppError::Internal
        let mut bad_source = source_doc.clone();
        bad_source.schema_version = 999;
        let err = validate_and_sanitize_output(&bad_source, base_output(vec![]))
            .expect_err("invalid source_doc must fail");
        assert!(matches!(err, AppError::Internal(_)));

        // Unsupported output schema_version -> AppError::BadRequest
        let mut bad_ver = base_output(vec![]);
        bad_ver.schema_version = DOC_IR_SCHEMA_VERSION + 1;
        assert!(matches!(
            validate_and_sanitize_output(&source_doc, bad_ver),
            Err(AppError::BadRequest(_))
        ));

        // Empty / whitespace pipeline_name -> AppError::BadRequest
        let mut bad_pipe = base_output(vec![]);
        bad_pipe.pipeline_name = "   ".into();
        assert!(matches!(
            validate_and_sanitize_output(&source_doc, bad_pipe),
            Err(AppError::BadRequest(_))
        ));

        // Reversed range (start > end)
        assert!(matches!(
            validate_and_sanitize_output(
                &source_doc,
                base_output(vec![TranslationSpan {
                    start_block: 2,
                    end_block: 1,
                    outputs: vec!["x".into()],
                }])
            ),
            Err(AppError::BadRequest(_))
        ));

        // Out-of-range end_block
        assert!(matches!(
            validate_and_sanitize_output(
                &source_doc,
                base_output(vec![TranslationSpan {
                    start_block: 0,
                    end_block: 8,
                    outputs: vec!["x".into()],
                }])
            ),
            Err(AppError::BadRequest(_))
        ));

        // Empty / blank / script-only / markup-only outputs rejected after sanitization & pruning
        for empty_outputs in [
            vec![],
            vec!["   ".into()],
            vec!["<script>alert(1)</script>".into()],
            vec!["<em>   </em>".into()],
            vec!["<ruby><rt> </rt></ruby>".into()],
            vec![
                "  ".into(),
                "<script>x</script>".into(),
                "<strong>\t\n</strong>".into(),
            ],
        ] {
            assert!(
                matches!(
                    validate_and_sanitize_output(
                        &source_doc,
                        base_output(vec![TranslationSpan {
                            start_block: 1,
                            end_block: 1,
                            outputs: empty_outputs.clone(),
                        }])
                    ),
                    Err(AppError::BadRequest(_))
                ),
                "expected BadRequest for outputs {empty_outputs:?}"
            );
        }

        // Overlapping spans
        assert!(matches!(
            validate_and_sanitize_output(
                &source_doc,
                base_output(vec![
                    TranslationSpan {
                        start_block: 1,
                        end_block: 2,
                        outputs: vec!["合".into()],
                    },
                    TranslationSpan {
                        start_block: 2,
                        end_block: 2,
                        outputs: vec!["重".into()],
                    },
                ])
            ),
            Err(AppError::BadRequest(_))
        ));

        // Non-ascending spans
        assert!(matches!(
            validate_and_sanitize_output(
                &source_doc,
                base_output(vec![
                    TranslationSpan {
                        start_block: 2,
                        end_block: 2,
                        outputs: vec!["二".into()],
                    },
                    TranslationSpan {
                        start_block: 1,
                        end_block: 1,
                        outputs: vec!["一".into()],
                    },
                ])
            ),
            Err(AppError::BadRequest(_))
        ));

        // Cross Heading -> Paragraph
        assert!(matches!(
            validate_and_sanitize_output(
                &source_doc,
                base_output(vec![TranslationSpan {
                    start_block: 0,
                    end_block: 1,
                    outputs: vec!["跨标题".into()],
                }])
            ),
            Err(AppError::BadRequest(_))
        ));

        // Cross quote_group boundary (None -> Some(1))
        assert!(matches!(
            validate_and_sanitize_output(
                &source_doc,
                base_output(vec![TranslationSpan {
                    start_block: 2,
                    end_block: 3,
                    outputs: vec!["跨引文".into()],
                }])
            ),
            Err(AppError::BadRequest(_))
        ));

        // Cross SceneBreak (3..=5) or directly hitting SceneBreak (4..=4)
        assert!(matches!(
            validate_and_sanitize_output(
                &source_doc,
                base_output(vec![TranslationSpan {
                    start_block: 3,
                    end_block: 5,
                    outputs: vec!["跨场景分隔".into()],
                }])
            ),
            Err(AppError::BadRequest(_))
        ));
        assert!(matches!(
            validate_and_sanitize_output(
                &source_doc,
                base_output(vec![TranslationSpan {
                    start_block: 4,
                    end_block: 4,
                    outputs: vec!["场景分隔".into()],
                }])
            ),
            Err(AppError::BadRequest(_))
        ));

        // Cross Paragraph -> IllustrationCaption (5..=6)
        assert!(matches!(
            validate_and_sanitize_output(
                &source_doc,
                base_output(vec![TranslationSpan {
                    start_block: 5,
                    end_block: 6,
                    outputs: vec!["跨图注".into()],
                }])
            ),
            Err(AppError::BadRequest(_))
        ));

        // Targeting captionless Illustration (7..=7)
        assert!(matches!(
            validate_and_sanitize_output(
                &source_doc,
                base_output(vec![TranslationSpan {
                    start_block: 7,
                    end_block: 7,
                    outputs: vec!["无图注插画".into()],
                }])
            ),
            Err(AppError::BadRequest(_))
        ));

        // Invalid footnote IDs (including when paired with blank value)
        for (bad_id, val) in [
            ("", "note"),
            ("bad id!", "note"),
            ("bad id!", "   "),
            (&"f".repeat(65), "note"),
        ] {
            let mut out = base_output(vec![]);
            out.footnotes.insert(bad_id.into(), val.into());
            assert!(
                matches!(
                    validate_and_sanitize_output(&source_doc, out),
                    Err(AppError::BadRequest(_))
                ),
                "expected BadRequest for footnote id {bad_id:?}"
            );
        }

        // Blank / script-only / markup-only footnote values are pruned after sanitization
        let mut fn_prune_out = base_output(vec![]);
        fn_prune_out.pipeline_name = "  trimmed_pipe  ".into();
        fn_prune_out.footnotes = BTreeMap::from([
            ("fn_blank".into(), "   ".into()),
            ("fn_script".into(), "<script>alert(1)</script>".into()),
            ("fn_empty_em".into(), "<em>  </em>".into()),
            ("fn_keep".into(), "  <script>x</script><em>有效</em>注  ".into()),
        ]);
        let (fn_sanitized, _) =
            validate_and_sanitize_output(&source_doc, fn_prune_out).expect("valid footnotes");
        assert_eq!(fn_sanitized.pipeline_name, "trimmed_pipe");
        assert_eq!(
            fn_sanitized.footnotes,
            BTreeMap::from([("fn_keep".into(), "<em>有效</em>注".into())])
        );

        // When all footnotes prune away, serialized JSON omits "footnotes"
        let mut all_blank_fn = base_output(vec![]);
        all_blank_fn.footnotes = BTreeMap::from([
            ("fn_a".into(), "   ".into()),
            ("fn_b".into(), "<ruby><rt>  </rt></ruby>".into()),
        ]);
        let (all_blank_sanitized, _) =
            validate_and_sanitize_output(&source_doc, all_blank_fn).expect("all-blank footnotes");
        assert!(all_blank_sanitized.footnotes.is_empty());
        let all_blank_json = serde_json::to_string(&all_blank_sanitized).expect("serialize");
        assert!(!all_blank_json.contains("footnotes"));

        // Span bridging a skipped empty/markup-only paragraph is rejected end-to-end
        let gap_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "前段".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "<em>   </em>".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "后段".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        assert!(matches!(
            validate_and_sanitize_output(
                &gap_doc,
                base_output(vec![TranslationSpan {
                    start_block: 0,
                    end_block: 2,
                    outputs: vec!["跨越空段".into()],
                }])
            ),
            Err(AppError::BadRequest(_))
        ));
        let (_, gap_plain) = validate_and_sanitize_output(
            &gap_doc,
            base_output(vec![
                TranslationSpan {
                    start_block: 0,
                    end_block: 0,
                    outputs: vec!["前段译文".into()],
                },
                TranslationSpan {
                    start_block: 2,
                    end_block: 2,
                    outputs: vec!["后段译文".into()],
                },
            ]),
        )
        .expect("separate spans around empty paragraph should pass");
        assert_eq!(gap_plain, "前段译文\n\n后段译文");

        // Valid multi-block span inside same anchor group (1..=2) + singleton Heading (0..=0) + singleton IllustrationCaption (6..=6)
        let valid = base_output(vec![
            TranslationSpan {
                start_block: 0,
                end_block: 0,
                outputs: vec!["第一章".into()],
            },
            TranslationSpan {
                start_block: 1,
                end_block: 2,
                outputs: vec!["合并后的段落".into()],
            },
            TranslationSpan {
                start_block: 6,
                end_block: 6,
                outputs: vec!["插画译文".into()],
            },
        ]);
        let (sanitized, plain) =
            validate_and_sanitize_output(&source_doc, valid).expect("valid spans should pass");
        assert_eq!(sanitized.translated_title.as_deref(), Some("第一章"));
        assert_eq!(plain, "第一章\n\n合并后的段落\n\n插画译文");

        // Heading level 2 + script-only explicit translated_title + leading script-only item in block 0..=0
        // prunes leading blank output BEFORE auto-deriving translated_title
        let h2_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![DocBlock::Heading {
                idx: 0,
                level: 2,
                text: "第二章".into(),
            }],
            BTreeMap::new(),
        );
        let h2_out = ChapterTranslationOutput {
            schema_version: DOC_IR_SCHEMA_VERSION,
            pipeline_name: "test_pipe".into(),
            translated_title: Some("  <script>alert(1)</script>  ".into()),
            spans: vec![TranslationSpan {
                start_block: 0,
                end_block: 0,
                outputs: vec![
                    "<script>alert(1)</script>".into(),
                    "<em>第二章</em>".into(),
                ],
            }],
            footnotes: BTreeMap::new(),
        };
        let (h2_sanitized, h2_plain) =
            validate_and_sanitize_output(&h2_doc, h2_out).expect("h2 auto-derive should pass");
        assert_eq!(h2_sanitized.spans[0].outputs, vec!["<em>第二章</em>"]);
        assert_eq!(h2_sanitized.translated_title.as_deref(), Some("第二章"));
        assert_eq!(h2_plain, "第二章");

        // Illustration-only chapter with empty spans passes cleanly
        let illus_doc = ChapterDocument::new(
            ChapterKind::Illustration,
            vec![DocBlock::Illustration {
                idx: 0,
                asset: "cover.jpg".into(),
                width: Some(1200),
                height: Some(1600),
                layout: IllustrationLayout::FullPage,
                caption: None,
            }],
            BTreeMap::new(),
        );
        let (illus_sanitized, illus_plain) =
            validate_and_sanitize_output(&illus_doc, base_output(vec![]))
                .expect("empty spans on illustration chapter should pass");
        assert_eq!(illus_sanitized.translated_title, None);
        assert_eq!(illus_plain, "");
    }

    #[tokio::test]
    async fn persist_chapter_translation_sanitizes_markup_derives_title_and_plain_text() {
        let db = setup_test_db().await;
        let chapter_id = uid("ch");

        let source_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "第一章 黎明".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "原文一段".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "原文二段".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::from([("fn1".into(), "原文注".into())]),
        );
        let source_doc_json = serde_json::to_string(&source_doc).expect("serialize source_doc");

        chapters::ActiveModel {
            id: Set(chapter_id.clone()),
            novel_id: Set("n_1".into()),
            chapter_idx: Set(0),
            title: Set(Some("第一章 黎明".into())),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set("第一章 黎明\n原文一段\n原文二段".into()),
            normalized_text: Set("第一章 黎明\n原文一段\n原文二段".into()),
            source_doc_json: Set(source_doc_json),
            source_text_scalar_count: Set(13),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::NO_TRANSLATE.into()),
        }
        .insert(&db)
        .await
        .expect("insert chapter");

        let output = ChapterTranslationOutput {
            schema_version: DOC_IR_SCHEMA_VERSION,
            pipeline_name: "  bootstrap_qa  ".into(),
            translated_title: None,
            spans: vec![
                TranslationSpan {
                    start_block: 0,
                    end_block: 0,
                    outputs: vec![
                        "  <script>alert(1)</script><em>第一章</em> <span class=\"x\">黎明</span>  "
                            .into(),
                    ],
                },
                TranslationSpan {
                    start_block: 1,
                    end_block: 2,
                    outputs: vec![
                        "  「<ruby>超电磁炮<rt>Railgun</rt></ruby>」<sup data-fn=\"fn1\" onclick=\"bad()\">[1]</sup>  "
                            .into(),
                        "   ".into(),
                        "<strong>结尾</strong> 3 < 5".into(),
                    ],
                },
            ],
            footnotes: BTreeMap::from([
                ("fn1".into(), " <script>x</script><em>注释</em>内容 ".into()),
                ("fn_drop".into(), " <script>drop()</script><em>  </em> ".into()),
            ]),
        };

        persist_chapter_translation(
            &db,
            &chapter_id,
            &source_doc,
            output,
            chapter_status::TRANSLATED,
        )
        .await
        .expect("persist should succeed");

        let saved = chapters::Entity::find_by_id(&chapter_id)
            .one(&db)
            .await
            .expect("query chapter")
            .expect("chapter exists");

        assert_eq!(saved.translation_status, chapter_status::TRANSLATED);
        assert_eq!(saved.translated_title.as_deref(), Some("第一章 黎明"));
        assert_eq!(
            saved.translation_text,
            "第一章 黎明\n\n「超电磁炮」[1]\n\n结尾 3 < 5"
        );

        let decoded: ChapterTranslationOutput =
            serde_json::from_str(&saved.translation_doc_json).expect("parse saved doc json");
        assert_eq!(decoded.pipeline_name, "bootstrap_qa");
        assert_eq!(decoded.translated_title.as_deref(), Some("第一章 黎明"));
        assert_eq!(decoded.spans[0].outputs, vec!["<em>第一章</em> 黎明"]);
        assert_eq!(
            decoded.spans[1].outputs,
            vec![
                r#"「<ruby>超电磁炮<rt>Railgun</rt></ruby>」<sup data-fn="fn1">[1]</sup>"#,
                "<strong>结尾</strong> 3 &lt; 5",
            ]
        );
        assert_eq!(decoded.footnotes.len(), 1);
        assert_eq!(
            decoded.footnotes.get("fn1").map(String::as_str),
            Some("<em>注释</em>内容")
        );

        // Explicit translated_title gets sanitized & stripped, overriding auto-derivation
        let explicit_title_out = ChapterTranslationOutput::from_one_to_one(
            "bootstrap_qa",
            Some("  <strong>自定义标题</strong><script>evil()</script> ".into()),
            BTreeMap::from([(0, "第一章 黎明".into())]),
            BTreeMap::new(),
        );
        persist_chapter_translation(
            &db,
            &chapter_id,
            &source_doc,
            explicit_title_out,
            chapter_status::TRANSLATED,
        )
        .await
        .expect("persist with explicit title");
        let saved_explicit = chapters::Entity::find_by_id(&chapter_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved_explicit.translated_title.as_deref(), Some("自定义标题"));

        // When translated_title is None and block 0 is NOT Heading level 1|2, existing translated_title is preserved
        let no_heading_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![DocBlock::Heading {
                idx: 0,
                level: 3,
                text: "小节".into(),
            }],
            BTreeMap::new(),
        );
        let h3_out = ChapterTranslationOutput::from_one_to_one(
            "bootstrap_qa",
            None,
            BTreeMap::from([(0, "三级标题".into())]),
            BTreeMap::new(),
        );
        persist_chapter_translation(
            &db,
            &chapter_id,
            &no_heading_doc,
            h3_out,
            chapter_status::TRANSLATED,
        )
        .await
        .expect("persist h3 doc");
        let saved_h3 = chapters::Entity::find_by_id(&chapter_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            saved_h3.translated_title.as_deref(),
            Some("自定义标题"),
            "None translated_title should not wipe existing translated_title"
        );

        // Invalid output returns BadRequest and leaves existing DB row untouched
        let invalid_out = ChapterTranslationOutput {
            schema_version: DOC_IR_SCHEMA_VERSION,
            pipeline_name: "bootstrap_qa".into(),
            translated_title: Some("不应该写入".into()),
            spans: vec![TranslationSpan {
                start_block: 0,
                end_block: 1,
                outputs: vec!["跨标题非法合段".into()],
            }],
            footnotes: BTreeMap::new(),
        };
        let bad_err = persist_chapter_translation(
            &db,
            &chapter_id,
            &source_doc,
            invalid_out,
            chapter_status::QA_FAILED,
        )
        .await
        .expect_err("invalid output must fail");
        assert!(matches!(bad_err, AppError::BadRequest(_)));
        let untouched = chapters::Entity::find_by_id(&chapter_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(untouched.translated_title.as_deref(), Some("自定义标题"));
        assert_eq!(untouched.translation_status, chapter_status::TRANSLATED);

        // Blank status returns BadRequest and leaves existing DB row untouched
        let blank_status_err = persist_chapter_translation(
            &db,
            &chapter_id,
            &no_heading_doc,
            ChapterTranslationOutput::from_one_to_one(
                "bootstrap_qa",
                None,
                BTreeMap::from([(0, "三级标题".into())]),
                BTreeMap::new(),
            ),
            "   ",
        )
        .await
        .expect_err("blank status must fail");
        assert!(matches!(blank_status_err, AppError::BadRequest(_)));

        // Missing chapter returns AppError::NotFound
        let missing_err = persist_chapter_translation(
            &db,
            "ch_nonexistent",
            &no_heading_doc,
            ChapterTranslationOutput::from_one_to_one(
                "bootstrap_qa",
                None,
                BTreeMap::from([(0, "三级标题".into())]),
                BTreeMap::new(),
            ),
            chapter_status::TRANSLATED,
        )
        .await
        .expect_err("missing chapter must fail");
        assert!(matches!(missing_err, AppError::NotFound(_)));
    }

    #[tokio::test]
    async fn report_job_progress_updates_translation_jobs_columns() {
        let db = setup_test_db().await;
        let job_id = uid("job");

        translation_jobs::ActiveModel {
            id: Set(job_id.clone()),
            user_id: Set("u_1".into()),
            novel_id: Set("n_1".into()),
            status: Set(premium_job_status::TRANSLATING.into()),
            created_at: Set(1000),
            updated_at: Set(1000),
            job_kind: Set("premium".into()),
            checkpoint_json: Set(String::new()),
            pipeline_name: Set("bootstrap_qa".into()),
            mode: Set("translate".into()),
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("block".into()),
        }
        .insert(&db)
        .await
        .expect("insert job");

        report_job_progress(&db, &job_id, 7, 25, "paragraph")
            .await
            .expect("report_job_progress should succeed");

        let updated = translation_jobs::Entity::find_by_id(&job_id)
            .one(&db)
            .await
            .expect("query job")
            .expect("job exists");
        assert_eq!(updated.progress_done, 7);
        assert_eq!(updated.progress_total, 25);
        assert_eq!(updated.progress_unit, "paragraph");
        assert!(
            updated.updated_at > 1000,
            "updated_at should refresh, got {}",
            updated.updated_at
        );

        // Clamping: done > total and whitespace-padded unit
        report_job_progress(&db, &job_id, 30, 25, "  chapter  ")
            .await
            .expect("done > total should clamp");
        let clamped_over = translation_jobs::Entity::find_by_id(&job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(clamped_over.progress_done, 25);
        assert_eq!(clamped_over.progress_total, 25);
        assert_eq!(clamped_over.progress_unit, "chapter");

        // Clamping: total == 0 and blank unit falls back to "block"
        report_job_progress(&db, &job_id, 5, 0, "   ")
            .await
            .expect("total == 0 should clamp done to 0");
        let clamped_zero = translation_jobs::Entity::find_by_id(&job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(clamped_zero.progress_done, 0);
        assert_eq!(clamped_zero.progress_total, 0);
        assert_eq!(clamped_zero.progress_unit, "block");

        // Clamping: negative values clamp to 0 and empty unit falls back to "block"
        report_job_progress(&db, &job_id, -3, -10, "")
            .await
            .expect("negative values should clamp to 0");
        let clamped_neg = translation_jobs::Entity::find_by_id(&job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(clamped_neg.progress_done, 0);
        assert_eq!(clamped_neg.progress_total, 0);
        assert_eq!(clamped_neg.progress_unit, "block");

        // Reporting progress for a synthetic/non-existent job_id (e.g., bench runs) succeeds cleanly
        report_job_progress(&db, "bench_nonexistent_job", 3, 10, "chapter")
            .await
            .expect("missing job row should be a no-op");
    }

    async fn insert_bare_chapter(
        db: &DatabaseConnection,
        id: &str,
        novel_id: &str,
        idx: i64,
        kind: &str,
        status: &str,
    ) {
        chapters::ActiveModel {
            id: Set(id.into()),
            novel_id: Set(novel_id.into()),
            chapter_idx: Set(idx),
            title: Set(Some("t".into())),
            translated_title: Set(None),
            chapter_kind: Set(kind.into()),
            source_text: Set("src".into()),
            normalized_text: Set("src".into()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(3),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(status.into()),
        }
        .insert(db)
        .await
        .expect("insert chapter");
    }

    #[tokio::test]
    async fn load_story_chapters_orders_by_idx_and_pending_excludes_settled() {
        let db = setup_test_db().await;
        let novel_id = uid("novel");
        let other_novel = uid("novel_other");

        insert_bare_chapter(&db, &uid("ch"), &novel_id, 3, chapter_kind::STORY, chapter_status::NO_TRANSLATE).await;
        insert_bare_chapter(&db, &uid("ch"), &novel_id, 1, chapter_kind::STORY, chapter_status::TRANSLATED).await;
        insert_bare_chapter(&db, &uid("ch"), &novel_id, 2, chapter_kind::STORY, chapter_status::QA_FAILED).await;
        insert_bare_chapter(&db, &uid("ch"), &novel_id, 0, chapter_kind::STORY, chapter_status::SKIPPED).await;
        insert_bare_chapter(&db, &uid("ch"), &novel_id, 4, chapter_kind::ILLUSTRATION, chapter_status::NO_TRANSLATE).await;
        insert_bare_chapter(&db, &uid("ch"), &other_novel, 0, chapter_kind::STORY, chapter_status::NO_TRANSLATE).await;

        let all = load_story_chapters(&db, &novel_id)
            .await
            .expect("load story chapters");
        let idxs: Vec<i64> = all.iter().map(|c| c.chapter_idx).collect();
        assert_eq!(
            idxs,
            vec![0, 1, 2, 3],
            "non-story chapters and other novels are excluded, ordered by chapter_idx"
        );

        let pending = load_pending_story_chapters(&db, &novel_id)
            .await
            .expect("load pending chapters");
        let pending_idxs: Vec<i64> = pending.iter().map(|c| c.chapter_idx).collect();
        let pending_statuses: Vec<&str> = pending
            .iter()
            .map(|c| c.translation_status.as_str())
            .collect();
        assert_eq!(
            pending_idxs,
            vec![2, 3],
            "skipped and translated chapters are excluded"
        );
        assert_eq!(
            pending_statuses,
            vec![chapter_status::QA_FAILED, chapter_status::NO_TRANSLATE],
            "qa_failed / no_translate still count as pending"
        );
    }

    /// 插一条最小的 premium 任务行，返回任务 id。
    async fn insert_bare_job(db: &DatabaseConnection, status: &str) -> String {
        let job_id = uid("job");
        translation_jobs::ActiveModel {
            id: Set(job_id.clone()),
            user_id: Set("u_1".into()),
            novel_id: Set("n_1".into()),
            status: Set(status.into()),
            created_at: Set(1000),
            updated_at: Set(1000),
            job_kind: Set("premium".into()),
            checkpoint_json: Set(String::new()),
            pipeline_name: Set("bootstrap_qa".into()),
            mode: Set("translate".into()),
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("block".into()),
        }
        .insert(db)
        .await
        .expect("insert job");
        job_id
    }

    async fn job_status_of(db: &DatabaseConnection, job_id: &str) -> String {
        translation_jobs::Entity::find_by_id(job_id)
            .one(db)
            .await
            .expect("query job")
            .expect("job exists")
            .status
    }

    #[tokio::test]
    async fn set_job_status_moves_active_jobs_but_never_touches_finished_ones() {
        let db = setup_test_db().await;
        let active = [
            premium_job_status::QUEUED,
            premium_job_status::RUNNING,
            premium_job_status::BOOTSRAP,
            premium_job_status::TRANSLATING,
        ];
        let finished = [
            premium_job_status::DONE,
            premium_job_status::FAILED,
            premium_job_status::CANCELLED,
        ];
        let mut jobs = Vec::new();
        for status in active.into_iter().chain(finished) {
            jobs.push((insert_bare_job(&db, status).await, status));
        }

        for (job_id, _) in &jobs {
            set_job_status(&db, job_id, premium_job_status::BOOTSRAP)
                .await
                .expect("set status");
        }

        for (job_id, before) in jobs {
            let expected = if finished.contains(&before) {
                before
            } else {
                premium_job_status::BOOTSRAP
            };
            assert_eq!(
                job_status_of(&db, &job_id).await,
                expected,
                "{before} → {expected}"
            );
        }

        assert!(
            matches!(
                set_job_status(&db, "j_blank", "   ").await,
                Err(AppError::BadRequest(_))
            ),
            "空状态被拒绝"
        );
        set_job_status(&db, "bench_missing_job", premium_job_status::TRANSLATING)
            .await
            .expect("missing job row should be a no-op");
    }

    #[tokio::test]
    async fn clear_novel_translation_resets_unskipped_story_chapters_of_that_novel_only() {
        let db = setup_test_db().await;
        let (novel_id, other_novel) = (uid("novel"), uid("novel"));
        let (translated, qa_failed, other_chapter, skipped_story) =
            (uid("ch"), uid("ch"), uid("ch"), uid("ch"));
        insert_bare_chapter(
            &db,
            &translated,
            &novel_id,
            0,
            chapter_kind::STORY,
            chapter_status::TRANSLATED,
        )
        .await;
        insert_bare_chapter(
            &db,
            &qa_failed,
            &novel_id,
            1,
            chapter_kind::STORY,
            chapter_status::QA_FAILED,
        )
        .await;
        insert_bare_chapter(
            &db,
            &skipped_story,
            &novel_id,
            2,
            chapter_kind::STORY,
            chapter_status::SKIPPED,
        )
        .await;
        insert_bare_chapter(
            &db,
            &other_chapter,
            &other_novel,
            0,
            chapter_kind::STORY,
            chapter_status::TRANSLATED,
        )
        .await;
        for chapter_id in [&translated, &qa_failed, &other_chapter] {
            chapters::Entity::update_many()
                .col_expr(chapters::Column::TranslationText, Expr::value("旧译文"))
                .col_expr(chapters::Column::TranslationDocJson, Expr::value("{}"))
                .col_expr(chapters::Column::TranslatedTitle, Expr::value(Some("译题")))
                .filter(chapters::Column::Id.eq(chapter_id.as_str()))
                .exec(&db)
                .await
                .expect("seed translation");
        }

        let cleared = clear_novel_translation(&db, &novel_id)
            .await
            .expect("clear");
        assert_eq!(cleared, 2, "translated 与 qa_failed 两章被清");

        let row = |chapter_id: &str| {
            let db = db.clone();
            let chapter_id = chapter_id.to_owned();
            async move {
                chapters::Entity::find_by_id(chapter_id)
                    .one(&db)
                    .await
                    .expect("query chapter")
                    .expect("chapter exists")
            }
        };
        for chapter_id in [&translated, &qa_failed] {
            let reset = row(chapter_id).await;
            assert_eq!(reset.translation_status, chapter_status::NO_TRANSLATE);
            assert!(reset.translation_text.is_empty());
            assert!(reset.translation_doc_json.is_empty());
            assert!(reset.translated_title.is_none());
        }
        assert_eq!(
            row(&skipped_story).await.translation_status,
            chapter_status::SKIPPED,
            "跳过的章节不动"
        );
        let untouched = row(&other_chapter).await;
        assert_eq!(untouched.translation_status, chapter_status::TRANSLATED);
        assert_eq!(untouched.translation_text, "旧译文", "别的小说不受影响");

        assert_eq!(
            clear_novel_translation(&db, &uid("novel"))
                .await
                .expect("clear nothing"),
            0
        );
    }

    #[tokio::test]
    async fn mark_job_done_skips_cancelled_failed_and_foreign_jobs() {
        let db = setup_test_db().await;
        let novel_id = uid("novel");
        let other_novel = uid("novel_other");
        let running_id = uid("job_running");
        let cancelled_id = uid("job_cancelled");
        let failed_id = uid("job_failed");
        let foreign_id = uid("job_foreign");
        let base = 1000;

        for (id, novel, status) in [
            (&running_id, &novel_id, premium_job_status::RUNNING),
            (&cancelled_id, &novel_id, premium_job_status::CANCELLED),
            (&failed_id, &novel_id, premium_job_status::FAILED),
            (&foreign_id, &other_novel, premium_job_status::RUNNING),
        ] {
            translation_jobs::ActiveModel {
                id: Set(id.clone()),
                user_id: Set("u_1".into()),
                novel_id: Set(novel.clone()),
                status: Set(status.into()),
                created_at: Set(base),
                updated_at: Set(base),
                job_kind: Set("premium".into()),
                checkpoint_json: Set(String::new()),
                pipeline_name: Set("bootstrap_qa".into()),
                mode: Set("translate".into()),
                progress_total: Set(0),
                progress_done: Set(0),
                progress_unit: Set("block".into()),
            }
            .insert(&db)
            .await
            .expect("insert job");
        }

        async fn job_row(db: &DatabaseConnection, id: &str) -> translation_jobs::Model {
            translation_jobs::Entity::find_by_id(id)
                .one(db)
                .await
                .expect("query job")
                .expect("job exists")
        }

        mark_job_done(&db, &novel_id, &running_id).await.expect("mark running job");
        mark_job_done(&db, &novel_id, &cancelled_id)
            .await
            .expect("cancelled job is a no-op");
        mark_job_done(&db, &novel_id, &failed_id)
            .await
            .expect("failed job is a no-op");
        mark_job_done(&db, &novel_id, &foreign_id)
            .await
            .expect("job of another novel is a no-op");
        mark_job_done(&db, &novel_id, "job_missing")
            .await
            .expect("missing job is a no-op");

        let running = job_row(&db, &running_id).await;
        assert_eq!(running.status, premium_job_status::DONE);
        assert!(running.updated_at > base, "updated_at should refresh");

        let cancelled = job_row(&db, &cancelled_id).await;
        assert_eq!(cancelled.status, premium_job_status::CANCELLED);
        assert_eq!(cancelled.updated_at, base, "cancelled job must stay untouched");

        let failed = job_row(&db, &failed_id).await;
        assert_eq!(failed.status, premium_job_status::FAILED);
        assert_eq!(failed.updated_at, base, "failed job must stay untouched");

        let foreign = job_row(&db, &foreign_id).await;
        assert_eq!(foreign.status, premium_job_status::RUNNING);
        assert_eq!(foreign.updated_at, base, "foreign novel job must stay untouched");
    }
}
