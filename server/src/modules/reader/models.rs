use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
pub struct TocItem {
    pub idx: i64,
    pub title: Option<String>,
    pub char_count: i64,
}

#[derive(Debug, Serialize)]
pub struct TocResponse {
    pub items: Vec<TocItem>,
    pub total: i64,
}

#[derive(Debug, Serialize)]
pub struct SegmentResponse {
    pub id: String,
    pub idx: i64,
    pub title: Option<String>,
    pub source_text: String,
    pub char_count: i64,
    pub total_segments: i64,
}

#[derive(Debug, Serialize)]
pub struct ProgressResponse {
    pub novel_id: String,
    pub chapter_or_page_idx: i64,
    pub offset_in_segment: i64,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateProgressRequest {
    pub chapter_or_page_idx: i64,
    pub offset_in_segment: i64,
}

#[derive(Debug, Deserialize)]
pub struct SegmentQuery {
    pub idx: Option<i64>,
}
