use std::path::Path;
use epub::doc::EpubDoc;
use crate::error::AppError;
use super::super::models::{ParseResult, ParsedChapter};

pub async fn parse_epub(path: &Path) -> crate::error::AppResult<ParseResult> {
    let mut doc = EpubDoc::new(path)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to open epub: {}", e)))?;

    let title = doc.mdata("title")
        .map(|m| m.value.clone())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
                .to_string()
        });
    let author = doc.mdata("creator").map(|m| m.value.clone());

    let cover_data = doc.get_cover().map(|(data, _mime)| data);

    let mut chapters = Vec::new();
    let num_chapters = doc.get_num_chapters();

    for i in 0..num_chapters {
        doc.set_current_chapter(i);
        if let Some(content) = doc.get_current() {
            let text = html2text::from_read(content.0.as_slice(), 80)
                .unwrap_or_default();
            let trimmed = text.trim();
            if trimmed.len() < 10 {
                continue;
            }

            let chapter_title = trimmed
                .lines()
                .next()
                .map(|line| {
                    let t = line.trim().to_string();
                    if t.len() > 100 {
                        t.chars().take(100).collect()
                    } else if t.is_empty() {
                        format!("Chapter {}", i + 1)
                    } else {
                        t
                    }
                })
                .unwrap_or_else(|| format!("Chapter {}", i + 1));

            chapters.push(ParsedChapter {
                title: Some(chapter_title),
                source_text: trimmed.to_string(),
            });
        }
    }

    if chapters.is_empty() {
        chapters.push(ParsedChapter {
            title: Some(title.clone()),
            source_text: "No text content could be extracted.".into(),
        });
    }

    Ok(ParseResult {
        title,
        author,
        chapters,
        cover_data,
    })
}
