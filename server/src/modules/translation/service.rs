//! Translation service 层。
//!
//! premium 模式重构后，原有的边读边翻（fast mode）相关函数已移除。
//! 当前仅保留小说语言检测（供 novel 模块在上传后异步调用）。
//! premium 模式的翻译编排见 `premium/` 子模块。

use sea_orm::{
    ColumnTrait, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect,
};

use crate::entities;
use crate::error::{AppError, AppResult};

/// 检测小说原文语言：从中间章节采样 section 拼接为样本，调用 LLM 判定语言。
/// 检测结果回写 novels.source_language，供后续翻译流程使用。
pub async fn detect_novel_language(
    db: &DatabaseConnection,
    novel_id: &str,
    llm: &super::llm_client::LlmClient,
) -> AppResult<String> {
    let total = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::NovelId.eq(novel_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .count(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    if total == 0 {
        return Ok("Unknown".to_string());
    }

    let mid = (total / 2) as u64;
    let offset = mid.saturating_sub(2);

    let sections = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::NovelId.eq(novel_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .order_by_asc(entities::chapter_sections::Column::SectionIdx)
        .offset(Some(offset))
        .limit(Some(5))
        .all(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    let mut sample = String::new();
    for sec in &sections {
        if sample.chars().count() >= 500 {
            break;
        }
        sample.push_str(&sec.source_text);
    }
    let sample: String = sample.chars().take(500).collect();

    if sample.trim().is_empty() {
        return Ok("Unknown".to_string());
    }

    tracing::info!(
        novel = %novel_id,
        sample_scalar_count = sample.chars().count(),
        "detecting source language"
    );

    todo!("not implement!");
}
