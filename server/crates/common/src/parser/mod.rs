pub mod dom_purifier;
pub mod epub_parser;
pub mod image_dim;
pub mod normalize;

use std::path::Path;

#[derive(Debug, Clone)]
pub struct ExtractedAsset {
    /// 规范化唯一资源文件名，如 `"asset_0001.jpg"`
    pub asset_name: String,
    /// EPUB ZIP 内的原始规范化路径
    pub original_zip_path: String,
    pub mime_type: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ParsedChapter {
    pub title: Option<String>,
    pub source_text: String,
    pub normalized_text: String,
    pub doc: crate::doc_ir::ChapterDocument,
}

#[derive(Debug)]
pub struct ParseResult {
    pub title: String,
    pub author: Option<String>,
    pub detected_language: Option<String>,
    pub chapters: Vec<ParsedChapter>,
    pub cover_data: Option<Vec<u8>>,
    pub assets: Vec<ExtractedAsset>,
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
