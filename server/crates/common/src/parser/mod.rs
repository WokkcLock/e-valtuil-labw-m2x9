pub mod epub_parser;
pub mod normalize;

use std::path::Path;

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

pub async fn parse_novel(file_path: &Path, format: &str) -> crate::error::AppResult<ParseResult> {
    match format {
        "epub" => epub_parser::parse_epub(file_path).await,
        _ => Err(crate::error::AppError::BadRequest(format!(
            "unsupported format: {}",
            format
        ))),
    }
}
