use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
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

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct Folder {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct ChapterOrPage {
    pub id: String,
    pub novel_id: String,
    pub idx: i64,
    pub title: Option<String>,
    pub source_text: String,
    pub source_text_hash: String,
    pub char_count: i64,
}

#[derive(Debug, Serialize)]
pub struct NovelListItem {
    pub id: String,
    pub title: String,
    pub author: Option<String>,
    pub format: String,
    pub cover_path: Option<String>,
    pub filesize_bytes: i64,
    pub folder_id: Option<String>,
    pub created_at: i64,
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
        }
    }
}

#[derive(Debug, Serialize)]
pub struct NovelListResponse {
    pub novels: Vec<NovelListItem>,
    pub total: i64,
}

#[derive(Debug, Serialize)]
pub struct NovelDetail {
    pub id: String,
    pub title: String,
    pub author: Option<String>,
    pub format: String,
    pub source_filename: String,
    pub cover_path: Option<String>,
    pub filesize_bytes: i64,
    pub folder_id: Option<String>,
    pub created_at: i64,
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

#[derive(Debug, Deserialize)]
pub struct MoveToFolderRequest {
    pub folder_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParsedChapter {
    pub title: Option<String>,
    pub source_text: String,
}

#[derive(Debug)]
pub struct ParseResult {
    pub title: String,
    pub author: Option<String>,
    pub chapters: Vec<ParsedChapter>,
    pub cover_data: Option<Vec<u8>>,
}
