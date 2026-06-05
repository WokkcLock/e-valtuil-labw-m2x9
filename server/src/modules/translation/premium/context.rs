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

    /// 层1：全书稳定前缀
    pub async fn build_book_prefix(&self, _novel_id: &str) -> AppResult<String> {
        todo!("build_book_prefix: 从 novels.bootstrap_data_json + glossary_entries 读取")
    }

    /// 层2：章节稳定前缀
    pub async fn build_chapter_prefix(&self, _chapter_id: &str) -> AppResult<String> {
        todo!("build_chapter_prefix: 从 chapters.summary + glossary_entries(scope=chapter) 读取")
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
