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
//!   后者再排除本流水线已 `translated` 的章节。
//! - [`ChapterTranslationInput::from_doc`]：把文档按结构锚点（标题、场景分隔、插画、引文组）划分为
//!   [`AnchorGroup`]，同组内允许自由合段/拆段，跨组禁止合并；
//!   [`ChapterTranslationInput::iter_blocks`] 给出块粒度的可译单元。
//!
//! # 后向契约（流水线输出 → 数据库）
//! - [`ChapterTranslationOutput`] 通过有序不重叠的 [`TranslationSpan`] 描述译文块映射，
//!   [`validate_and_sanitize_output`] / [`persist_chapter_translation`] 在落库前强制校验并清洗行内微标记，
//!   按 `(chapter_id, pipeline_name)` upsert 到 `chapter_translations`：每条流水线各有自己的一整份译文，互不覆盖。
//! - 阅读端按流水线取用：[`load_chapter_translation`] 取单章、[`chapter_translation_statuses`] 取整本状态，
//!   [`pipeline_translation_summaries`] / [`primary_pipeline`] 给出每条流水线的进度与该书的「主」流水线。
//! - 清场：[`clear_chapter_translations`] 只清某条流水线的译文行；[`load_pending_story_chapters`] /
//!   [`count_unsettled_story_chapters`] 把 `translated` / `qa_failed` 视为已结算。
//! - 流水线私有中间态只写 `pipeline_states`（见 `common::pipeline_state::PipelineStateStore`），
//!   按 `(pipeline_name, scope_type, scope_id, state_key)` 隔离。
//! - `chapter_sections` 是 `bootstrap_qa` 的私有表，其他流水线不得读写。
//!
//! # 任务契约
//! - [`report_job_progress`]：把进度写到 `translation_jobs`（job 不存在时安全 no-op）。
//! - [`report_job_stage`]：流水线进入新阶段（预分析 / 术语 / 翻译）时写 `stage`，任务状态保持通用；
//!   不覆盖已结束的任务。
//! - [`mark_job_done`]：全部章节结算后把 job 标为 `done`（不覆盖已 `cancelled` / `failed` 的任务）。
//! - 取消协作：在关键检查点检查 `ctx.cancel.is_cancelled()`，被取消时提交已完成部分后尽快安全退出。

use std::collections::{BTreeMap, HashMap};

use common::constants::{chapter_kind, chapter_status, premium_job_status};
use common::doc_ir::{
    ChapterDocument, DOC_IR_SCHEMA_VERSION, DocBlock, is_safe_fn_id, sanitize_micro_markup,
    strip_micro_markup,
};
use common::entities::{chapter_translations, chapters, translation_jobs};
use common::error::{AppError, AppResult};
use sea_orm::sea_query::Expr;
use sea_orm::sea_query::OnConflict;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseBackend,
    DatabaseConnection, EntityTrait, JsonValue, QueryFilter, QueryOrder, Statement,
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


/// 以 `chapter_id` 为键取 JSON 的原始查询（`chapter_translations` 没有 `novel_id`，按小说取行要 JOIN `chapters`）。
async fn query_rows(
    db: &DatabaseConnection,
    sql: &str,
    values: Vec<sea_orm::sea_query::Value>,
) -> AppResult<Vec<JsonValue>> {
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            sql,
            values,
        ))
        .await?
        .into_iter()
        .map(|row| {
            let mut map = serde_json::Map::new();
            for (idx, column) in row.column_names().iter().enumerate() {
                // SQLite 动态类型：整数列（COUNT / MAX）按 i64 读，其余按文本读
                let value = row
                    .try_get_by::<Option<i64>, _>(idx)
                    .ok()
                    .flatten()
                    .map(JsonValue::from)
                    .or_else(|| {
                        row.try_get_by::<Option<String>, _>(idx)
                            .ok()
                            .flatten()
                            .map(JsonValue::String)
                    })
                    .unwrap_or(JsonValue::Null);
                map.insert(column.to_owned(), value);
            }
            JsonValue::Object(map)
        })
        .collect();
    Ok(rows)
}

fn row_str(row: &JsonValue, key: &str) -> String {
    row.get(key)
        .and_then(JsonValue::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn row_i64(row: &JsonValue, key: &str) -> i64 {
    row.get(key).and_then(JsonValue::as_i64).unwrap_or(0)
}

/// 把一条流水线对某章的整章译文 upsert 进 `chapter_translations`（主键 `(chapter_id, pipeline_name)`）。
pub async fn upsert_chapter_translation(
    db: &DatabaseConnection,
    chapter_id: &str,
    pipeline_name: &str,
    translation_text: String,
    translation_doc_json: String,
    translated_title: Option<String>,
    status: &str,
) -> AppResult<()> {
    let now = chrono::Utc::now().timestamp();
    let row = chapter_translations::ActiveModel {
        chapter_id: Set(chapter_id.to_owned()),
        pipeline_name: Set(pipeline_name.to_owned()),
        translation_text: Set(translation_text),
        translation_doc_json: Set(translation_doc_json),
        translation_status: Set(status.to_owned()),
        translated_title: Set(translated_title.clone()),
        updated_at: Set(now),
    };
    // 已有行：覆盖正文与状态；标题只在本次给了显式标题时覆盖（None 保留旧值）
    let on_conflict = OnConflict::columns([
        chapter_translations::Column::ChapterId,
        chapter_translations::Column::PipelineName,
    ])
    .update_columns([
        chapter_translations::Column::TranslationText,
        chapter_translations::Column::TranslationDocJson,
        chapter_translations::Column::TranslationStatus,
        chapter_translations::Column::UpdatedAt,
    ])
    .to_owned();
    let mut on_conflict = on_conflict;
    if let Some(title) = translated_title {
        on_conflict.value(chapter_translations::Column::TranslatedTitle, title);
    }
    chapter_translations::Entity::insert(row)
        .on_conflict(on_conflict)
        .exec(db)
        .await?;
    Ok(())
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

    // 章节必须存在：译文行以 chapter_id 为键，没有章节的译文无从归属
    chapters::Entity::find_by_id(chapter_id)
        .one(db)
        .await?
        .ok_or_else(|| AppError::NotFound("chapter".into()))?;

    upsert_chapter_translation(
        db,
        chapter_id,
        &sanitized_output.pipeline_name,
        translation_text,
        translation_doc_json,
        sanitized_output.translated_title,
        status,
    )
    .await
}

/// 只改某条流水线对某章的译文状态；该章还没有译文行时建一条空文本行占位。
pub async fn set_chapter_translation_status(
    db: &DatabaseConnection,
    chapter_id: &str,
    pipeline_name: &str,
    status: &str,
) -> AppResult<()> {
    let status = status.trim();
    if status.is_empty() {
        return Err(AppError::BadRequest(
            "chapter translation status must not be empty".into(),
        ));
    }
    let now = chrono::Utc::now().timestamp();
    let row = chapter_translations::ActiveModel {
        chapter_id: Set(chapter_id.to_owned()),
        pipeline_name: Set(pipeline_name.to_owned()),
        translation_text: Set(String::new()),
        translation_doc_json: Set(String::new()),
        translation_status: Set(status.to_owned()),
        translated_title: Set(None),
        updated_at: Set(now),
    };
    chapter_translations::Entity::insert(row)
    .on_conflict(
        OnConflict::columns([
            chapter_translations::Column::ChapterId,
            chapter_translations::Column::PipelineName,
        ])
        .value(chapter_translations::Column::TranslationStatus, Expr::value(status))
        .value(chapter_translations::Column::UpdatedAt, Expr::value(now))
        .to_owned(),
    )
    .exec(db)
    .await?;
    Ok(())
}

/// 某条流水线对某章的译文行。
pub async fn load_chapter_translation(
    db: &DatabaseConnection,
    chapter_id: &str,
    pipeline_name: &str,
) -> AppResult<Option<chapter_translations::Model>> {
    chapter_translations::Entity::find_by_id((chapter_id.to_owned(), pipeline_name.to_owned()))
        .one(db)
        .await
        .map_err(AppError::from)
}

/// 某本书在某条流水线下的 `chapter_id → translation_status`（没有译文行的章节不在表里）。
pub async fn chapter_translation_statuses(
    db: &DatabaseConnection,
    novel_id: &str,
    pipeline_name: &str,
) -> AppResult<HashMap<String, String>> {
    let rows = query_rows(
        db,
        "SELECT ct.chapter_id AS chapter_id, ct.translation_status AS translation_status \
         FROM chapter_translations ct JOIN chapters c ON c.id = ct.chapter_id \
         WHERE c.novel_id = ? AND ct.pipeline_name = ?",
        vec![novel_id.into(), pipeline_name.into()],
    )
    .await?;
    Ok(rows
        .iter()
        .map(|row| (row_str(row, "chapter_id"), row_str(row, "translation_status")))
        .collect())
}

/// 某本书 story 章节的总数。
pub async fn count_story_chapters(db: &DatabaseConnection, novel_id: &str) -> AppResult<u64> {
    let rows = query_rows(
        db,
        "SELECT COUNT(*) AS n FROM chapters WHERE novel_id = ? AND chapter_kind = ?",
        vec![novel_id.into(), chapter_kind::STORY.into()],
    )
    .await?;
    Ok(rows.first().map(|r| row_i64(r, "n")).unwrap_or(0) as u64)
}

/// 某本书在某条流水线下尚未结算（既非 `translated` 也非 `qa_failed`）的 story 章节数。
pub async fn count_unsettled_story_chapters(
    db: &DatabaseConnection,
    novel_id: &str,
    pipeline_name: &str,
) -> AppResult<u64> {
    let rows = query_rows(
        db,
        "SELECT COUNT(*) AS n FROM chapters c \
         WHERE c.novel_id = ? AND c.chapter_kind = ? AND NOT EXISTS (\
             SELECT 1 FROM chapter_translations ct WHERE ct.chapter_id = c.id AND ct.pipeline_name = ? \
             AND ct.translation_status IN ('translated', 'qa_failed'))",
        vec![
            novel_id.into(),
            chapter_kind::STORY.into(),
            pipeline_name.into(),
        ],
    )
    .await?;
    Ok(rows.first().map(|r| row_i64(r, "n")).unwrap_or(0) as u64)
}

/// 某条流水线在某本书上已结算的 `(pipeline_name, 已结算章数)` 列表（只列出至少有一章已译的流水线）。
pub async fn translated_pipelines(
    db: &DatabaseConnection,
    novel_id: &str,
) -> AppResult<Vec<(String, i64)>> {
    let rows = query_rows(
        db,
        "SELECT ct.pipeline_name AS pipeline_name, \
                SUM(CASE WHEN ct.translation_status IN ('translated', 'qa_failed') THEN 1 ELSE 0 END) AS n \
         FROM chapter_translations ct JOIN chapters c ON c.id = ct.chapter_id \
         WHERE c.novel_id = ? AND c.chapter_kind = ? \
         GROUP BY ct.pipeline_name ORDER BY ct.pipeline_name",
        vec![novel_id.into(), chapter_kind::STORY.into()],
    )
    .await?;
    Ok(rows
        .iter()
        .map(|row| (row_str(row, "pipeline_name"), row_i64(row, "n")))
        .collect())
}

/// 清掉某条流水线在某本书上的全部译文行，返回删除的行数。
pub async fn clear_chapter_translations(
    db: &DatabaseConnection,
    novel_id: &str,
    pipeline_name: &str,
) -> AppResult<u64> {
    let res = db
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "DELETE FROM chapter_translations WHERE pipeline_name = ? \
             AND chapter_id IN (SELECT id FROM chapters WHERE novel_id = ?)",
            vec![pipeline_name.into(), novel_id.into()],
        ))
        .await?;
    Ok(res.rows_affected())
}

/// 一条流水线在某本书上的章节进度。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineChapterSummary {
    pub pipeline_name: String,
    /// story 章节总数。
    pub chapter_total: i64,
    /// 状态为 `translated` / `qa_failed` 的章数。
    pub chapter_translated: i64,
    /// 还没结算的章数（`chapter_total - chapter_translated`，不小于 0）。
    pub chapter_pending: i64,
}

/// 多本书的进度：`novel_id → 各流水线的进度`（按 `pipeline_name` 排序；只列出至少有一行译文的流水线）。
pub async fn pipeline_translation_summaries(
    db: &DatabaseConnection,
    novel_ids: &[String],
) -> AppResult<HashMap<String, Vec<PipelineChapterSummary>>> {
    let mut summaries: HashMap<String, Vec<PipelineChapterSummary>> = HashMap::new();
    if novel_ids.is_empty() {
        return Ok(summaries);
    }
    // 第一个占位符是 chapter_kind，其后才是 novel_id 列表
    let id_values = |ids: &[String]| -> Vec<sea_orm::sea_query::Value> {
        std::iter::once(chapter_kind::STORY.into())
            .chain(ids.iter().map(|id| id.as_str().into()))
            .collect()
    };

    let totals = query_rows(
        db,
        &format!(
            "SELECT novel_id, COUNT(*) AS n FROM chapters WHERE chapter_kind = ? AND novel_id IN ({}) \
             GROUP BY novel_id",
            placeholders(novel_ids.len())
        ),
        id_values(novel_ids),
    )
    .await?;
    let mut story_totals: HashMap<String, i64> = HashMap::new();
    for row in &totals {
        story_totals.insert(row_str(row, "novel_id"), row_i64(row, "n"));
    }

    let rows = query_rows(
        db,
        &format!(
            "SELECT c.novel_id AS novel_id, ct.pipeline_name AS pipeline_name, COUNT(*) AS total, \
             SUM(CASE WHEN ct.translation_status IN ('translated', 'qa_failed') THEN 1 ELSE 0 END) AS translated \
             FROM chapter_translations ct JOIN chapters c ON c.id = ct.chapter_id \
             WHERE c.chapter_kind = ? AND c.novel_id IN ({}) \
             GROUP BY c.novel_id, ct.pipeline_name ORDER BY c.novel_id, ct.pipeline_name",
            placeholders(novel_ids.len())
        ),
        id_values(novel_ids),
    )
    .await?;
    for row in &rows {
        let novel_id = row_str(row, "novel_id");
        let pipeline_name = row_str(row, "pipeline_name");
        let story_total = story_totals.get(&novel_id).copied().unwrap_or(0);
        let translated = row_i64(row, "translated").max(0);
        summaries.entry(novel_id).or_default().push(PipelineChapterSummary {
            pipeline_name,
            chapter_total: story_total,
            chapter_translated: translated,
            chapter_pending: story_total.saturating_sub(translated),
        });
    }
    Ok(summaries)
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// 某本书的「主」流水线：已结算章数最多者；并列时取最近更新者，再并列按名称顺序。
/// 一行译文都没有时退到 [`DEFAULT_PIPELINE_NAME`](crate::pipeline::DEFAULT_PIPELINE_NAME)。
pub async fn primary_pipeline(db: &DatabaseConnection, novel_id: &str) -> AppResult<String> {
    let rows = query_rows(
        db,
        "SELECT ct.pipeline_name AS pipeline_name, COUNT(*) AS n, MAX(ct.updated_at) AS latest \
         FROM chapter_translations ct JOIN chapters c ON c.id = ct.chapter_id \
         WHERE c.novel_id = ? AND c.chapter_kind = ? AND ct.translation_status IN ('translated', 'qa_failed') \
         GROUP BY ct.pipeline_name ORDER BY n DESC, latest DESC, ct.pipeline_name ASC LIMIT 1",
        vec![novel_id.into(), chapter_kind::STORY.into()],
    )
    .await?;
    Ok(rows
        .first()
        .map(|row| row_str(row, "pipeline_name"))
        .unwrap_or_else(|| crate::pipeline::DEFAULT_PIPELINE_NAME.to_owned()))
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

/// 更新任务所处的阶段（自由文本，常见值见 `constants::premium_job_stage`：`bootstrap` / `glossary` / `translating`），
/// 供界面显示。任务状态本身保持通用（`running`），不被阶段覆盖。
///
/// 只对还没结束的任务生效：已被取消或已结束的任务不会被流水线的阶段更新盖回去。
/// 任务不存在时安全 no-op。
pub async fn report_job_stage(db: &DatabaseConnection, job_id: &str, stage: &str) -> AppResult<()> {
    let stage = stage.trim();
    if stage.is_empty() {
        return Err(AppError::BadRequest("job stage must not be empty".into()));
    }
    let now = chrono::Utc::now().timestamp();
    translation_jobs::Entity::update_many()
        .col_expr(translation_jobs::Column::Stage, Expr::value(stage))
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

/// 列出 novel 下全部 `story` 章节（按 `chapter_idx` 升序），供流水线做前向投影。
///
/// 不过滤翻译状态：已译章节仍是上下文参考、全书术语统计等分析的语料来源。
/// 只取本流水线待翻译章节请用 [`load_pending_story_chapters`]。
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

/// 列出 novel 下本流水线待翻译的 `story` 章节（按 `chapter_idx` 升序）：没有该流水线 `translated` 译文行的章节。
///
/// `no_translate` / `translating` / `qa_failed` 等都算待翻译，流水线据自己的私有状态决定哪些块真正需要送入模型。
pub async fn load_pending_story_chapters(
    db: &DatabaseConnection,
    novel_id: &str,
    pipeline_name: &str,
) -> AppResult<Vec<chapters::Model>> {
    let statuses = chapter_translation_statuses(db, novel_id, pipeline_name).await?;
    let chapters = load_story_chapters(db, novel_id).await?;
    Ok(chapters
        .into_iter()
        .filter(|chapter| statuses.get(&chapter.id).map(String::as_str) != Some(chapter_status::TRANSLATED))
        .collect())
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
    use sea_orm::ActiveModelTrait;
    use super::*;
    use crate::test_support::{setup_test_db, uid};
    use common::constants::{chapter_kind, chapter_status, premium_job_stage, premium_job_status};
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
            chapter_kind: chapter_kind::STORY.into(),
            source_text: source_text.into(),
            normalized_text: normalized_text.into(),
            source_doc_json: source_doc_json.into(),
            source_text_scalar_count: 0,
            summary: None,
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
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set("第一章 黎明\n原文一段\n原文二段".into()),
            normalized_text: Set("第一章 黎明\n原文一段\n原文二段".into()),
            source_doc_json: Set(source_doc_json),
            source_text_scalar_count: Set(13),
            summary: Set(None),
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

        let saved = load_chapter_translation(&db, &chapter_id, "bootstrap_qa")
            .await
            .unwrap()
            .unwrap();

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
        let saved_explicit = load_chapter_translation(&db, &chapter_id, "bootstrap_qa")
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
        let saved_h3 = load_chapter_translation(&db, &chapter_id, "bootstrap_qa")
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
        let untouched = load_chapter_translation(&db, &chapter_id, "bootstrap_qa")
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
            status: Set(premium_job_status::RUNNING.into()),
            created_at: Set(1000),
            updated_at: Set(1000),
            job_kind: Set("premium".into()),
            checkpoint_json: Set(String::new()),
            pipeline_name: Set("bootstrap_qa".into()),
            mode: Set("translate".into()),
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("block".into()),
            stage: Set(String::new()),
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
            chapter_kind: Set(kind.into()),
            source_text: Set("src".into()),
            normalized_text: Set("src".into()),
            source_doc_json: Set(String::new()),
            source_text_scalar_count: Set(3),
            summary: Set(None),
        }
        .insert(db)
        .await
        .expect("insert chapter");
        if !status.is_empty() {
            let _ = crate::test_support::insert_translation(db, id, "bootstrap_qa", "", status).await;
        }
    }

    #[tokio::test]
    async fn load_story_chapters_orders_by_idx_and_pending_excludes_settled() {
        let db = setup_test_db().await;
        let novel_id = uid("novel");
        let other_novel = uid("novel_other");

        insert_bare_chapter(&db, &uid("ch"), &novel_id, 3, chapter_kind::STORY, chapter_status::NO_TRANSLATE).await;
        insert_bare_chapter(&db, &uid("ch"), &novel_id, 1, chapter_kind::STORY, chapter_status::TRANSLATED).await;
        insert_bare_chapter(&db, &uid("ch"), &novel_id, 2, chapter_kind::STORY, chapter_status::QA_FAILED).await;
        insert_bare_chapter(&db, &uid("ch"), &novel_id, 0, chapter_kind::STORY, chapter_status::NO_TRANSLATE).await;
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

        let pending = load_pending_story_chapters(&db, &novel_id, "bootstrap_qa")
            .await
            .expect("load pending chapters");
        let pending_idxs: Vec<i64> = pending.iter().map(|c| c.chapter_idx).collect();
        assert_eq!(
            pending_idxs,
            vec![0, 2, 3],
            "只有本流水线 translated 的章节被排除"
        );
        assert_eq!(
            load_pending_story_chapters(&db, &novel_id, "jsonl_window")
                .await
                .unwrap()
                .len(),
            4,
            "别的流水线没有译文行，每章都待翻译"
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
            stage: Set(String::new()),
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
    async fn report_job_stage_marks_active_jobs_but_never_touches_finished_ones() {
        let db = setup_test_db().await;
        let active = [premium_job_status::QUEUED, premium_job_status::RUNNING];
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
            report_job_stage(&db, job_id, premium_job_stage::BOOTSTRAP)
                .await
                .expect("report stage");
        }

        for (job_id, before) in jobs {
            let expected = if finished.contains(&before) {
                ""
            } else {
                premium_job_stage::BOOTSTRAP
            };
            assert_eq!(
                job_stage_of(&db, &job_id).await,
                expected,
                "{before} → {expected:?}"
            );
            assert_eq!(job_status_of(&db, &job_id).await, before, "阶段不改状态");
        }

        assert!(
            matches!(
                report_job_stage(&db, "j_blank", "   ").await,
                Err(AppError::BadRequest(_))
            ),
            "空阶段被拒绝"
        );
        report_job_stage(&db, "bench_missing_job", premium_job_stage::TRANSLATING)
            .await
            .expect("missing job row should be a no-op");
    }

    #[tokio::test]
    async fn clear_chapter_translations_removes_only_that_pipelines_rows_on_that_novel() {
        let db = setup_test_db().await;
        let (novel_id, other_novel) = (uid("novel"), uid("novel"));
        let (translated, qa_failed, other_chapter, other_pipeline) =
            (uid("ch"), uid("ch"), uid("ch"), uid("ch"));
        for (id, novel, idx, status) in [
            (&translated, &novel_id, 0, chapter_status::TRANSLATED),
            (&qa_failed, &novel_id, 1, chapter_status::QA_FAILED),
            (&other_pipeline, &novel_id, 2, chapter_status::TRANSLATED),
            (&other_chapter, &other_novel, 0, chapter_status::TRANSLATED),
        ] {
            insert_bare_chapter(&db, id, novel, idx, chapter_kind::STORY, status).await;
        }
        crate::test_support::insert_translation(&db, &other_pipeline, "jsonl_window", "别家译文", chapter_status::TRANSLATED).await;

        let cleared = clear_chapter_translations(&db, &novel_id, "bootstrap_qa")
            .await
            .expect("clear");
        assert_eq!(cleared, 3, "本流水线在本小说上的三行被清");

        assert!(load_chapter_translation(&db, &translated, "bootstrap_qa")
            .await
            .unwrap()
            .is_none());
        assert!(load_chapter_translation(&db, &qa_failed, "bootstrap_qa")
            .await
            .unwrap()
            .is_none());
        assert!(
            load_chapter_translation(&db, &other_pipeline, "jsonl_window")
                .await
                .unwrap()
                .is_some(),
            "别的流水线的译文不动"
        );
        assert!(
            load_chapter_translation(&db, &other_chapter, "bootstrap_qa")
                .await
                .unwrap()
                .is_some(),
            "别的小说不动"
        );

        assert_eq!(
            clear_chapter_translations(&db, &novel_id, "bootstrap_qa")
                .await
                .expect("clear nothing"),
            0
        );
    }

    #[tokio::test]
    async fn pipeline_summaries_count_translated_rows_per_pipeline() {
        let db = setup_test_db().await;
        let novel_id = uid("novel");
        for idx in 0..3 {
            insert_bare_chapter(&db, &uid("ch"), &novel_id, idx, chapter_kind::STORY, "").await;
        }
        let chapters = load_story_chapters(&db, &novel_id).await.unwrap();
        for (idx, chapter) in chapters.iter().enumerate() {
            let (status, pipeline) = match idx {
                0 => (chapter_status::TRANSLATED, "bootstrap_qa"),
                1 => (chapter_status::QA_FAILED, "bootstrap_qa"),
                2 => (chapter_status::TRANSLATING, "jsonl_window"),
                _ => unreachable!(),
            };
            crate::test_support::insert_translation(&db, &chapter.id, pipeline, "", status).await;
        }

        assert_eq!(count_story_chapters(&db, &novel_id).await.unwrap(), 3);
        assert_eq!(count_unsettled_story_chapters(&db, &novel_id, "bootstrap_qa").await.unwrap(), 1);
        assert_eq!(count_unsettled_story_chapters(&db, &novel_id, "jsonl_window").await.unwrap(), 3);
        assert_eq!(
            translated_pipelines(&db, &novel_id).await.unwrap(),
            // jsonl_window 那行是 translating：流水线仍在列表里，已结算数为 0
            vec![("bootstrap_qa".to_owned(), 2), ("jsonl_window".to_owned(), 0)]
        );
        assert_eq!(primary_pipeline(&db, &novel_id).await.unwrap(), "bootstrap_qa");
        assert_eq!(primary_pipeline(&db, &uid("novel")).await.unwrap(), crate::pipeline::DEFAULT_PIPELINE_NAME);

        let statuses = chapter_translation_statuses(&db, &novel_id, "bootstrap_qa").await.unwrap();
        assert_eq!(statuses.get(&chapters[0].id).map(String::as_str), Some(chapter_status::TRANSLATED));
        assert!(!statuses.contains_key(&chapters[2].id));

        let summaries = pipeline_translation_summaries(&db, &[novel_id.clone()]).await.unwrap();
        let rows = &summaries[&novel_id];
        assert_eq!(
            rows.iter().map(|r| (r.pipeline_name.as_str(), r.chapter_translated, r.chapter_pending)).collect::<Vec<_>>(),
            vec![("bootstrap_qa", 2, 1), ("jsonl_window", 0, 3)]
        );
        assert!(pipeline_translation_summaries(&db, &[]).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn per_pipeline_translations_never_overwrite_each_other() {
        let db = setup_test_db().await;
        let chapter_id = uid("ch");
        let chapter = make_chapter_model(&chapter_id, Some("第一章 黎明"), "第一章 黎明\n原文一段", "第一章 黎明\n原文一段", "");
        chapters::ActiveModel {
            id: Set(chapter_id.clone()),
            novel_id: Set(chapter.novel_id.clone()),
            chapter_idx: Set(0),
            title: Set(chapter.title.clone()),
            chapter_kind: Set(chapter.chapter_kind.clone()),
            source_text: Set(chapter.source_text.clone()),
            normalized_text: Set(chapter.normalized_text.clone()),
            source_doc_json: Set(chapter.source_doc_json.clone()),
            source_text_scalar_count: Set(0),
            summary: Set(None),
        }
        .insert(&db)
        .await
        .expect("insert chapter");
        let source_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![DocBlock::Heading { idx: 0, level: 1, text: "第一章 黎明".into() }],
            BTreeMap::new(),
        );
        for pipeline in ["bootstrap_qa", "jsonl_window"] {
            persist_chapter_translation(
                &db,
                &chapter_id,
                &source_doc,
                ChapterTranslationOutput::from_one_to_one(
                    pipeline,
                    None,
                    BTreeMap::from([(0, format!("{pipeline} 标题"))]),
                    BTreeMap::new(),
                ),
                chapter_status::TRANSLATED,
            )
            .await
            .unwrap();
        }
        let a = load_chapter_translation(&db, &chapter_id, "bootstrap_qa").await.unwrap().unwrap();
        let b = load_chapter_translation(&db, &chapter_id, "jsonl_window").await.unwrap().unwrap();
        assert_eq!(a.translation_text, "bootstrap_qa 标题");
        assert_eq!(b.translation_text, "jsonl_window 标题");
        assert_eq!(load_chapter_translation(&db, &chapter_id, "none").await.unwrap(), None);

        set_chapter_translation_status(&db, &chapter_id, "jsonl_window", chapter_status::QA_FAILED)
            .await
            .unwrap();
        let b = load_chapter_translation(&db, &chapter_id, "jsonl_window").await.unwrap().unwrap();
        assert_eq!(b.translation_status, chapter_status::QA_FAILED);
        assert_eq!(b.translation_text, "jsonl_window 标题", "只改状态不动正文");

        // 没有译文行的章节：建一条空占位
        let fresh = uid("ch");
        insert_bare_chapter(&db, &fresh, &chapter.novel_id, 1, chapter_kind::STORY, "").await;
        set_chapter_translation_status(&db, &fresh, "jsonl_window", chapter_status::NO_TRANSLATE)
            .await
            .unwrap();
        let row = load_chapter_translation(&db, &fresh, "jsonl_window").await.unwrap().unwrap();
        assert_eq!(row.translation_status, chapter_status::NO_TRANSLATE);
        assert!(row.translation_text.is_empty());
    }

    async fn job_stage_of(db: &DatabaseConnection, job_id: &str) -> String {
        translation_jobs::Entity::find_by_id(job_id)
            .one(db)
            .await
            .expect("query job")
            .expect("job exists")
            .stage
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
                stage: Set(String::new()),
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
