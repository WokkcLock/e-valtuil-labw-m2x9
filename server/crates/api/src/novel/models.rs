use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize)]
pub struct Novel {
    pub id: String,
    pub user_id: String,
    pub folder_id: Option<String>,
    pub title: String,
    pub author: Option<String>,
    pub format: String,
    pub source_filename: String,
    pub storage_path: String,
    pub cover_path: Option<String>,
    pub filesize_bytes: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<common::entities::novels::Model> for Novel {
    fn from(m: common::entities::novels::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            folder_id: m.folder_id,
            title: m.title,
            author: m.author,
            format: m.format,
            source_filename: m.source_filename,
            storage_path: m.storage_path,
            cover_path: m.cover_path,
            filesize_bytes: m.filesize_bytes,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Folder {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub created_at: i64,
}

impl From<common::entities::folders::Model> for Folder {
    fn from(m: common::entities::folders::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            name: m.name,
            created_at: m.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Chapter {
    pub id: String,
    pub novel_id: String,
    pub chapter_idx: i64,
    pub title: Option<String>,
    pub source_text: String,
    pub source_text_scalar_count: i64,
}

impl From<common::entities::chapters::Model> for Chapter {
    fn from(m: common::entities::chapters::Model) -> Self {
        Self {
            id: m.id,
            novel_id: m.novel_id,
            chapter_idx: m.chapter_idx,
            title: m.title,
            source_text: m.source_text,
            source_text_scalar_count: m.source_text_scalar_count,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NovelListItem {
    /// 小说 ID
    pub id: String,
    /// 标题
    pub title: String,
    /// 作者
    pub author: Option<String>,
    /// 文件格式（epub）
    pub format: String,
    /// 封面图片路径
    pub cover_path: Option<String>,
    /// 文件大小（字节）
    pub filesize_bytes: i64,
    /// 所属文件夹 ID（null 表示未分类）
    pub folder_id: Option<String>,
    /// 创建时间（Unix 秒）
    pub created_at: i64,
    /// 正文（story）章节总数
    pub chapter_total: i64,
    /// 已有译文的正文章节数（translated / qa_failed）
    pub chapter_translated: i64,
    /// 仍待翻译的正文章节数（不含跳过的）
    pub chapter_pending: i64,
}

impl From<Novel> for NovelListItem {
    fn from(n: Novel) -> Self {
        Self {
            id: n.id,
            title: n.title,
            author: n.author,
            format: n.format,
            cover_path: n.cover_path,
            filesize_bytes: n.filesize_bytes,
            folder_id: n.folder_id,
            created_at: n.created_at,
            chapter_total: 0,
            chapter_translated: 0,
            chapter_pending: 0,
        }
    }
}

/// 一本书正文章节的翻译概况。
#[derive(Debug, Default, Clone, Copy)]
pub struct ChapterSummary {
    pub total: i64,
    pub translated: i64,
    pub pending: i64,
}

impl NovelListItem {
    /// 填上章节统计。没有章节记录的书各项为 0。
    pub fn with_summary(mut self, summary: ChapterSummary) -> Self {
        self.chapter_total = summary.total;
        self.chapter_translated = summary.translated;
        self.chapter_pending = summary.pending;
        self
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NovelListResponse {
    /// 小说列表
    pub novels: Vec<NovelListItem>,
    /// 总数
    pub total: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NovelDetail {
    /// 小说 ID
    pub id: String,
    /// 标题
    pub title: String,
    /// 作者
    pub author: Option<String>,
    /// 文件格式（epub）
    pub format: String,
    /// 原始文件名
    pub source_filename: String,
    /// 封面图片路径
    pub cover_path: Option<String>,
    /// 文件大小（字节）
    pub filesize_bytes: i64,
    /// 所属文件夹 ID（null 表示未分类）
    pub folder_id: Option<String>,
    /// 创建时间（Unix 秒）
    pub created_at: i64,
    /// 更新时间（Unix 秒）
    pub updated_at: i64,
}

impl From<Novel> for NovelDetail {
    fn from(n: Novel) -> Self {
        Self {
            id: n.id,
            title: n.title,
            author: n.author,
            format: n.format,
            source_filename: n.source_filename,
            cover_path: n.cover_path,
            filesize_bytes: n.filesize_bytes,
            folder_id: n.folder_id,
            created_at: n.created_at,
            updated_at: n.updated_at,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MoveToFolderRequest {
    /// 目标文件夹 ID（null 表示移出文件夹）
    pub folder_id: Option<String>,
}

pub use common::parser::{ParseResult, ParsedChapter};
