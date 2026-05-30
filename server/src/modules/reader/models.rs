use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
pub struct TocItem {
    pub novel_index: i64,
    pub title: Option<String>,
    pub translated_title: Option<String>,
    pub source_text_scalar_count: i64,
}

#[derive(Debug, Serialize)]
pub struct TocResponse {
    pub items: Vec<TocItem>,
    pub total: i64,
}

#[derive(Debug, Serialize)]
pub struct ChapterResponse {
    pub id: String,
    pub novel_index: i64,
    pub title: Option<String>,
    pub translated_title: Option<String>,
    pub source_text: String,
    pub source_text_scalar_count: i64,
    pub total_chapters: i64,
}

#[derive(Debug, Serialize)]
pub struct ProgressResponse {
    pub novel_id: String,
    pub chapter_index: i64,
    pub scroll_y: i64,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateProgressRequest {
    pub chapter_index: i64,
    pub scroll_y: i64,
}

#[derive(Debug, Deserialize)]
pub struct ChapterQuery {
    pub novel_index: Option<i64>,
}
