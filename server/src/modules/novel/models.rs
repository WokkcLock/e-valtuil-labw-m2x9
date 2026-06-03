use serde::{Deserialize, Serialize};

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

impl From<crate::entities::novels::Model> for Novel {
    fn from(m: crate::entities::novels::Model) -> Self {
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

impl From<crate::entities::folders::Model> for Folder {
    fn from(m: crate::entities::folders::Model) -> Self {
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
    pub source_text_hash: String,
    pub source_text_scalar_count: i64,
}

impl From<crate::entities::chapters::Model> for Chapter {
    fn from(m: crate::entities::chapters::Model) -> Self {
        Self {
            id: m.id,
            novel_id: m.novel_id,
            chapter_idx: m.chapter_idx,
            title: m.title,
            source_text: m.source_text,
            source_text_hash: m.source_text_hash,
            source_text_scalar_count: m.source_text_scalar_count,
        }
    }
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
    pub normalized_text: String,
}

#[derive(Debug)]
pub struct ParseResult {
    pub title: String,
    pub author: Option<String>,
    pub chapters: Vec<ParsedChapter>,
    pub cover_data: Option<Vec<u8>>,
}
