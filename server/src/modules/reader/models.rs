use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

#[derive(Debug, Serialize, ToSchema)]
pub struct TocItem {
    pub chapter_idx: i64,
    pub title: Option<String>,
    pub source_text_scalar_count: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TocResponse {
    pub items: Vec<TocItem>,
    pub total: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ChapterResponse {
    pub id: String,
    pub chapter_idx: i64,
    pub title: Option<String>,
    pub source_text: String,
    pub source_text_scalar_count: i64,
    pub total_chapters: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ProgressResponse {
    pub novel_id: String,
    pub section_idx: i64,
    pub scroll_y: i64,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateProgressRequest {
    pub section_idx: i64,
    pub scroll_y: i64,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ChapterQuery {
    pub chapter_idx: Option<i64>,
}
