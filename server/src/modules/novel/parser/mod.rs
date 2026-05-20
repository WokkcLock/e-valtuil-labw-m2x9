pub mod epub_parser;
pub mod pdf_parser;

use super::models::ParseResult;
use std::path::Path;

pub async fn parse_novel(file_path: &Path, format: &str) -> crate::error::AppResult<ParseResult> {
    match format {
        "epub" => epub_parser::parse_epub(file_path).await,
        "pdf" => pdf_parser::parse_pdf(file_path).await,
        _ => Err(crate::error::AppError::BadRequest(format!(
            "unsupported format: {}",
            format
        ))),
    }
}
