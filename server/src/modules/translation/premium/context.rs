use sea_orm::DatabaseConnection;
use crate::error::AppResult;

/// 4 层上下文构建器
pub struct ContextBuilder {
    db: DatabaseConnection,
}

impl ContextBuilder {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// 层1：全书稳定前缀 —— glossary_entries(novel scope, status in approved/frozen)
    ///
    /// 注意：原设计计划读 `novels.bootstrap_data_json`，但该列已被 migration
    /// `20260607000001_premium_resumable.sql` 删除；bootstrap 分析结果现在由
    /// `BootStrapAgent::finish_bootstrap` 转化后全部写入 `glossary_entries`
    /// （scope_type='novel', status='frozen', origin='bootstrap_agent'，关键
    /// 内容存于 `prompt_hint` 字段）。因此全书前缀只从 glossary_entries 渲染。
    pub async fn build_book_prefix(&self, novel_id: &str) -> AppResult<String> {
        use crate::contants::glossary_scope_type;
        use crate::contants::glossary_status;
        use crate::entities::glossary_entries;
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

        // premium mode 可见：approved + frozen（见 glossary_entries entity 文档）
        let entries = glossary_entries::Entity::find()
            .filter(glossary_entries::Column::ScopeType.eq(glossary_scope_type::NOVEL))
            .filter(glossary_entries::Column::ScopeId.eq(novel_id))
            .filter(
                glossary_entries::Column::Status
                    .eq(glossary_status::APPROVED)
                    .or(glossary_entries::Column::Status.eq(glossary_status::FROZEN)),
            )
            // priority 大的先注入（KV cache 友好：稳定排序）
            .order_by_desc(glossary_entries::Column::Priority)
            .all(&self.db)
            .await?;

        let lines = entries
            .iter()
            .map(|e| {
                // 优先用 prompt_hint（bootstrap agent 产出的完整提示文本），
                // 否则 fallback 到 source_term → target_term 的简单渲染。
                match e.prompt_hint.as_deref() {
                    Some(hint) if !hint.trim().is_empty() => hint.to_string(),
                    _ => {
                        let term = e.source_term.clone().unwrap_or_default();
                        let target = e.target_term.clone().unwrap_or_default();
                        format!("{} → {}", term, target)
                    }
                }
            })
            .collect::<Vec<_>>();

        if lines.is_empty() {
            Ok(String::new())
        } else {
            Ok(format!("Glossary:\n{}", lines.join("\n")))
        }
    }

    /// 层2：章节稳定前缀 —— chapters.summary（bootstrap 产出的章摘要，可空）
    pub async fn build_chapter_prefix(&self, chapter_id: &str) -> AppResult<String> {
        use crate::entities::chapters;
        use sea_orm::EntityTrait;
        let chapter = chapters::Entity::find_by_id(chapter_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| crate::error::AppError::NotFound("chapter not found".into()))?;
        Ok(chapter.summary.unwrap_or_default())
    }

    /// 层3：section 动态上下文
    pub async fn build_section_context(
        &self,
        _section_ids: &[&str],
        _left_translated_count: usize,
        _right_original_count: usize,
    ) -> AppResult<String> {
        todo!("build_section_context: 动态拼装 section 级上下文")
    }

    /// 层4：修正信息（仅 repair 时附加）
    pub fn build_repair_context(&self, qa_failure: &str) -> String {
        format!("Previous translation failed QA:\n{}", qa_failure)
    }
}
