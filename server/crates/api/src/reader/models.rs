use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Serialize, ToSchema)]
pub struct TocItem {
    /// 章节 ID
    pub id: String,
    /// 章节序号（从 0 开始）
    pub chapter_idx: i64,
    /// 章节标题（原文）
    pub title: Option<String>,
    /// 原文标量字符数
    pub source_text_scalar_count: i64,
    /// 翻译状态：translated(已翻译) / translating(翻译中) / no_translate(未翻译)
    pub translation_status: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TocResponse {
    /// 章节列表（按 chapter_idx 升序）
    pub items: Vec<TocItem>,
    /// 章节总数
    pub total: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ChapterResponse {
    /// 章节 ID
    pub id: String,
    /// 章节序号
    pub chapter_idx: i64,
    /// 章节标题（原文）
    pub title: Option<String>,
    /// 整章拼接译文（未翻译完时可能为空或部分）
    pub translation_text: String,
    /// 该小说的章节总数
    pub total_chapters: i64,
    /// 翻译状态：no_translate / translating / premium_translate_running / translated / qa_failed / skipped
    pub translation_status: String,
    /// 产出这份译文的流水线名称（如 `bootstrap_qa`、`jsonl_window`）；还没有译文 IR 时为 null
    pub pipeline_name: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ProgressResponse {
    /// 小说 ID
    pub novel_id: String,
    /// 阅读到的章节序号
    pub section_idx: i64,
    /// 章节内滚动位置（像素）
    pub scroll_y: i64,
    /// 最后更新时间（Unix 秒，无记录时为 null）
    pub updated_at: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateProgressRequest {
    /// 阅读到的章节序号
    pub section_idx: i64,
    /// 章节内滚动位置（像素）
    pub scroll_y: i64,
}
