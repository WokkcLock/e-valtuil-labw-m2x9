use std::io::{BufReader, Read, Seek};
use std::path::{Path, PathBuf};

use epub::doc::{EpubDoc, NavPoint};

use super::normalize::normalize_text;
use super::super::models::{ParseResult, ParsedChapter};
use crate::error::AppError;

/// 扁平化后的 TOC 条目
#[derive(Clone)]
struct TocEntry {
    title: String,
    /// EPUB 归档内的绝对资源路径（不含 fragment）
    resource_path: PathBuf,
    /// 可选的 fragment 标识符（# 后面的部分）
    fragment: Option<String>,
}

pub async fn parse_epub(path: &Path) -> crate::error::AppResult<ParseResult> {
    let mut doc: EpubDoc<BufReader<std::fs::File>> = EpubDoc::new(path)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to open epub: {}", e)))?;

    let title = doc
        .mdata("title")
        .map(|m| m.value.clone())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
                .to_string()
        });
    let author = doc.mdata("creator").map(|m| m.value.clone());
    let cover_data = doc.get_cover().map(|(data, _mime)| data);

    let chapters = if !doc.toc.is_empty() {
        let entries = flatten_toc(&doc.toc);
        let entries = normalize_paths(entries, &doc);
        if entries.is_empty() {
            tracing::warn!("TOC entries all invalid, falling back to spine");
            extract_spine_chapters(&mut doc)
        } else {
            extract_toc_chapters(&mut doc, entries)
        }
    } else {
        tracing::info!("no TOC found, using spine for chapter extraction");
        extract_spine_chapters(&mut doc)
    };

    Ok(ParseResult {
        title,
        author,
        chapters,
        cover_data,
    })
}

// ---------------------------------------------------------------------------
// TOC-based extraction
// ---------------------------------------------------------------------------

/// 递归扁平化 NavPoint 树为有序列表（文档顺序：根节点优先，然后子节点）
fn flatten_toc(toc: &[NavPoint]) -> Vec<TocEntry> {
    let mut entries = Vec::new();
    for nav in toc {
        flatten_navpoint(nav, &mut entries);
    }
    entries
}

fn flatten_navpoint(nav: &NavPoint, entries: &mut Vec<TocEntry>) {
    entries.push(TocEntry {
        title: nav.label.clone(),
        resource_path: nav.content.clone(),
        fragment: None,
    });
    for child in &nav.children {
        flatten_navpoint(child, entries);
    }
}

/// 分离 fragment 标识符，过滤掉路径不存在的条目
fn normalize_paths<R: Read + Seek>(entries: Vec<TocEntry>, doc: &EpubDoc<R>) -> Vec<TocEntry> {
    entries
        .into_iter()
        .filter_map(|entry| {
            let path_str = entry.resource_path.to_string_lossy().to_string();
            let (base_path, fragment) = if let Some(idx) = path_str.find('#') {
                (PathBuf::from(&path_str[..idx]), Some(path_str[idx + 1..].to_string()))
            } else {
                (entry.resource_path.clone(), None)
            };

            if resource_exists(doc, &base_path) {
                Some(TocEntry {
                    resource_path: base_path,
                    fragment,
                    ..entry
                })
            } else {
                tracing::debug!(
                    "TOC entry '{}' references missing resource: {:?}",
                    entry.title,
                    base_path
                );
                None
            }
        })
        .collect()
}

fn resource_exists<R: Read + Seek>(doc: &EpubDoc<R>, path: &Path) -> bool {
    doc.resources.values().any(|r| r.path == path)
}

/// 按 TOC 条目提取章节内容
fn extract_toc_chapters<R: Read + Seek>(
    doc: &mut EpubDoc<R>,
    entries: Vec<TocEntry>,
) -> Vec<ParsedChapter> {
    let groups = group_by_resource(entries);
    let mut chapters = Vec::new();

    for (resource_path, group_entries) in groups {
        let html_bytes = match doc.get_resource_by_path(&resource_path) {
            Some(bytes) => bytes,
            None => continue,
        };

        if group_entries.len() == 1 && group_entries[0].fragment.is_none() {
            let text = html2text::from_read(html_bytes.as_slice(), 80).unwrap_or_default();
            let trimmed = text.trim();
            if trimmed.len() >= 10 {
                chapters.push(ParsedChapter {
                    title: Some(group_entries[0].title.clone()),
                    source_text: trimmed.to_string(),
                    normalized_text: normalize_text(trimmed),
                });
            }
        } else {
            let html_str = String::from_utf8_lossy(&html_bytes);
            for entry in &group_entries {
                let text = match &entry.fragment {
                    Some(frag_id) => {
                        extract_fragment_text(&html_str, frag_id).unwrap_or_default()
                    }
                    None => {
                        let text =
                            html2text::from_read(html_bytes.as_slice(), 80).unwrap_or_default();
                        text.trim().to_string()
                    }
                };
                let trimmed = text.trim();
                if trimmed.len() >= 10 {
                    chapters.push(ParsedChapter {
                        title: Some(entry.title.clone()),
                        source_text: trimmed.to_string(),
                        normalized_text: normalize_text(trimmed),
                    });
                }
            }
        }
    }

    chapters
}

/// 用 scraper 按 ID 提取 HTML 元素的文本内容
fn extract_fragment_text(html: &str, fragment_id: &str) -> Option<String> {
    use scraper::{Html, Selector};

    let document = Html::parse_document(html);

    let selector_str = format!("[id=\"{}\"]", fragment_id);
    let selector = Selector::parse(&selector_str).ok()?;
    let element = document.select(&selector).next()?;

    let text: String = element.text().collect();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 按 resource_path 对 TocEntry 分组，保持首次出现的顺序
fn group_by_resource(entries: Vec<TocEntry>) -> Vec<(PathBuf, Vec<TocEntry>)> {
    let mut order: Vec<PathBuf> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in &entries {
        if seen.insert(entry.resource_path.clone()) {
            order.push(entry.resource_path.clone());
        }
    }

    order
        .into_iter()
        .map(|path| {
            let group: Vec<TocEntry> = entries
                .iter()
                .filter(|e| e.resource_path == path)
                .cloned()
                .collect();
            (path, group)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Spine-based extraction (fallback)
// ---------------------------------------------------------------------------

/// 按 spine 条目顺序提取章节（原有逻辑）
fn extract_spine_chapters<R: Read + Seek>(doc: &mut EpubDoc<R>) -> Vec<ParsedChapter> {
    let mut chapters = Vec::new();
    let num_chapters = doc.get_num_chapters();

    for i in 0..num_chapters {
        doc.set_current_chapter(i);
        if let Some(content) = doc.get_current() {
            let text = html2text::from_read(content.0.as_slice(), 80).unwrap_or_default();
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
                normalized_text: normalize_text(trimmed),
            });
        }
    }

    if chapters.is_empty() {
        chapters.push(ParsedChapter {
            title: Some("Unknown".to_string()),
            source_text: "No text content could be extracted.".into(),
            normalized_text: "No text content could be extracted.".into(),
        });
    }

    chapters
}
