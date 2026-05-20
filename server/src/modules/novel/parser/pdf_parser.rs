use std::path::Path;
use crate::error::AppError;
use super::super::models::{ParseResult, ParsedChapter};

pub async fn parse_pdf(path: &Path) -> crate::error::AppResult<ParseResult> {
    let bytes = std::fs::read(path)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to read pdf: {}", e)))?;

    let text = pdf_extract::extract_text_from_mem(&bytes)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to extract pdf text: {}", e)))?;

    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown")
        .to_string();

    let pages: Vec<&str> = text.split('\x0c').collect();

    let chapters: Vec<ParsedChapter> = pages
        .iter()
        .enumerate()
        .filter(|(_, page)| !page.trim().is_empty())
        .map(|(i, page)| ParsedChapter {
            title: Some(format!("Page {}", i + 1)),
            source_text: page.trim().to_string(),
        })
        .collect();

    let chapters = if chapters.is_empty() {
        vec![ParsedChapter {
            title: Some(title.clone()),
            source_text: text,
        }]
    } else {
        chapters
    };

    Ok(ParseResult {
        title,
        author: None,
        chapters,
        cover_data: None,
    })
}
