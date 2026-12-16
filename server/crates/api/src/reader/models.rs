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
    /// 该流水线下的翻译状态：translated / qa_failed / no_translate（这条流水线还没翻这章）
    pub translation_status: String,
    /// 章节类型（story / illustration / meta …）：非 story 的章节不翻译，客户端据此显示「不需要翻译」
    pub chapter_kind: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TocResponse {
    /// 这些状态来自哪条流水线（`pipeline` 参数；不传时为这本书的主流水线）
    pub pipeline: String,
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
    /// 该流水线的整章拼接译文（这条流水线还没翻这章时为空串）
    pub translation_text: String,
    /// 该小说的章节总数
    pub total_chapters: i64,
    /// 该流水线下的翻译状态：no_translate / translated / qa_failed
    pub translation_status: String,
    /// 这份译文来自哪条流水线（`pipeline` 参数；不传时为这本书的主流水线）
    pub pipeline_name: String,
    /// 章节类型（story / illustration / meta …）：非 story 的章节不翻译，客户端据此显示「不需要翻译」
    pub chapter_kind: String,
    /// 结构保持渲染文档：源文档每个块按原位排列，可翻译块带 `source_html` / `translation_html`
    /// （这条流水线没译这章时所有块只有原文，`translated` 为 false）。`translation_text` 仍保留给旧客户端。
    pub doc: super::render::RenderDoc,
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
