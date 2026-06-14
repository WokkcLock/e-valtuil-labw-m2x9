use std::io::{BufReader, Read, Seek};
use std::path::{Path, PathBuf};

use epub::doc::{EpubDoc, NavPoint};

use super::normalize::normalize_text;
use super::super::models::{ParseResult, ParsedChapter};
use crate::error::AppError;

/// 扁平化后的 TOC 条目（章节边界）
#[derive(Clone)]
struct TocEntry {
    title: String,
    resource_path: PathBuf,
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

    // 解析 OPF guide 找正文起点（EPUB spec type="text"）
    let body_start_path = read_opf_body_start(path);
    if let Some(ref p) = body_start_path {
        tracing::debug!("OPF guide body start: {:?}", p);
    }

    let chapters = if !doc.toc.is_empty() {
        let entries = flatten_toc(&doc.toc);
        let entries = normalize_toc_paths(entries, &doc);
        if entries.is_empty() {
            tracing::warn!("TOC entries all invalid, falling back to spine");
            extract_spine_chapters(&mut doc)
        } else {
            extract_toc_spine_chapters(&mut doc, entries, body_start_path.as_deref())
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
// OPF guide 解析
// ---------------------------------------------------------------------------

/// 解析 OPF 文件，返回 guide 中 type="text" 的资源路径（相对于 OPF 目录）。
/// 这是 EPUB spec 明确定义的"正文起点"标记。
fn read_opf_body_start(epub_path: &Path) -> Option<PathBuf> {
    use std::fs::File;
    use std::io::BufReader;

    let file = File::open(epub_path).ok()?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file)).ok()?;

    // 先读 container.xml 找 OPF 路径
    let opf_path = {
        let mut container = archive.by_name("META-INF/container.xml").ok()?;
        let mut buf = String::new();
        container.read_to_string(&mut buf).ok()?;
        parse_opf_path_from_container(&buf)?
    };

    let opf_dir = PathBuf::from(&opf_path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();

    let opf_content = {
        let mut opf_file = archive.by_name(&opf_path).ok()?;
        let mut buf = String::new();
        opf_file.read_to_string(&mut buf).ok()?;
        buf
    };

    parse_guide_text_href(&opf_content, &opf_dir)
}

fn parse_opf_path_from_container(xml: &str) -> Option<String> {
    // <rootfile full-path="content.opf" .../>
    let start = xml.find("full-path=\"")? + "full-path=\"".len();
    let end = xml[start..].find('"')? + start;
    Some(xml[start..end].to_string())
}

/// 从 OPF XML 中提取 <guide><reference type="text" href="..."/></guide> 的路径
fn parse_guide_text_href(opf: &str, opf_dir: &Path) -> Option<PathBuf> {
    let guide_start = opf.find("<guide")? ;
    let guide_end = opf[guide_start..].find("</guide>")? + guide_start;
    let guide_section = &opf[guide_start..guide_end];

    // 找 type="text" 的 reference
    let mut search = guide_section;
    loop {
        let ref_start = search.find("<reference")?;
        let ref_end = search[ref_start..].find('>')? + ref_start;
        let ref_tag = &search[ref_start..=ref_end];

        if ref_tag.contains("type=\"text\"") || ref_tag.contains("type='text'") {
            let href = extract_attr(ref_tag, "href")?;
            // 去掉 fragment
            let base = href.split('#').next().unwrap_or(&href);
            let path = opf_dir.join(base);
            // 规范化路径分隔符
            return Some(PathBuf::from(path.to_string_lossy().replace('\\', "/")));
        }

        search = &search[ref_start + 1..];
    }
}

fn extract_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    for quote in ['"', '\''] {
        let pattern = format!("{}={}", name, quote);
        if let Some(start) = tag.find(&pattern) {
            let value_start = start + pattern.len();
            let end = tag[value_start..].find(quote)? + value_start;
            return Some(&tag[value_start..end]);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// TOC 扁平化 + 路径规范化
// ---------------------------------------------------------------------------

fn flatten_toc(toc: &[NavPoint]) -> Vec<TocEntry> {
    let mut entries = Vec::new();
    for nav in toc {
        flatten_navpoint(nav, &mut entries);
    }
    entries
}

fn flatten_navpoint(nav: &NavPoint, entries: &mut Vec<TocEntry>) {
    let path_str = nav.content.to_string_lossy().to_string();
    let base_path = if let Some(idx) = path_str.find('#') {
        PathBuf::from(&path_str[..idx])
    } else {
        nav.content.clone()
    };
    entries.push(TocEntry {
        title: nav.label.clone(),
        resource_path: base_path,
    });
    for child in &nav.children {
        flatten_navpoint(child, entries);
    }
}

/// 过滤掉资源不存在的条目，并按资源路径去重（同路径只保留第一个标题）
fn normalize_toc_paths<R: Read + Seek>(
    entries: Vec<TocEntry>,
    doc: &EpubDoc<R>,
) -> Vec<TocEntry> {
    let mut seen = std::collections::HashSet::new();
    entries
        .into_iter()
        .filter(|e| {
            if !resource_exists(doc, &e.resource_path) {
                tracing::debug!(
                    "TOC entry '{}' references missing resource: {:?}",
                    e.title,
                    e.resource_path
                );
                return false;
            }
            seen.insert(e.resource_path.clone())
        })
        .collect()
}

fn resource_exists<R: Read + Seek>(doc: &EpubDoc<R>, path: &Path) -> bool {
    doc.resources.values().any(|r| r.path == path)
}

// ---------------------------------------------------------------------------
// TOC + Spine 联合提取（核心逻辑）
// ---------------------------------------------------------------------------

/// 以 TOC 条目作为章节边界，将 spine 中两条 TOC 之间的所有文件合并为一章。
///
/// 过滤策略（优先级从高到低）：
/// 1. OPF guide type="text"：只保留 spine 位置 >= 正文起点的 TOC 条目（EPUB spec 语义）
/// 2. Fallback：字数 < 200 的章节视为非正文页丢弃
fn extract_toc_spine_chapters<R: Read + Seek>(
    doc: &mut EpubDoc<R>,
    toc_entries: Vec<TocEntry>,
    body_start_path: Option<&Path>,
) -> Vec<ParsedChapter> {
    let spine_paths: Vec<PathBuf> = doc
        .spine
        .iter()
        .filter_map(|item| doc.resources.get(&item.idref).map(|r| r.path.clone()))
        .collect();

    // 找每个 TOC 条目在 spine 中的起始索引
    let toc_spine_indices: Vec<(usize, &TocEntry)> = toc_entries
        .iter()
        .filter_map(|entry| {
            let idx = spine_paths.iter().position(|p| p == &entry.resource_path)?;
            Some((idx, entry))
        })
        .collect();

    if toc_spine_indices.is_empty() {
        tracing::warn!("no TOC entries matched spine, falling back to spine extraction");
        return extract_spine_chapters(doc);
    }

    // 确定正文 spine 起始索引
    let body_spine_start: Option<usize> = body_start_path.and_then(|bp| {
        spine_paths.iter().position(|p| p == bp)
    });

    if let Some(idx) = body_spine_start {
        tracing::debug!("body start at spine[{}]: {:?}", idx, body_start_path);
    } else if body_start_path.is_some() {
        tracing::debug!("guide body start not found in spine, will use char-count fallback");
    }

    let mut chapters = Vec::new();

    for i in 0..toc_spine_indices.len() {
        let (start_idx, entry) = toc_spine_indices[i];
        let end_idx = toc_spine_indices
            .get(i + 1)
            .map(|(idx, _)| *idx)
            .unwrap_or(spine_paths.len());

        // 策略1：OPF guide 前置过滤——章节起点在正文起点之前则跳过（前言/目次等）
        if let Some(body_start) = body_spine_start {
            if start_idx < body_start {
                tracing::debug!(
                    "skipping pre-body chapter '{}' (spine[{}] < body_start[{}])",
                    entry.title, start_idx, body_start
                );
                continue;
            }
        }

        // 合并 [start_idx, end_idx) 内所有 spine 文件的文本
        let mut combined_text = String::new();
        for spine_idx in start_idx..end_idx {
            let path = &spine_paths[spine_idx];
            if let Some(bytes) = doc.get_resource_by_path(path) {
                let text = html2text::from_read(bytes.as_slice(), 80).unwrap_or_default();
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    if !combined_text.is_empty() {
                        combined_text.push('\n');
                    }
                    combined_text.push_str(trimmed);
                }
            }
        }

        let trimmed = combined_text.trim();
        let char_count = trimmed.chars().count();

        // 策略2：字数过滤
        // - 有 guide 时：阈值 500，过滤著者紹介/奥付等后置非正文页
        // - 无 guide 时：阈值 200，过滤前后置杂页
        let min_chars = if body_spine_start.is_some() { 500 } else { 200 };
        if char_count < min_chars {
            tracing::debug!(
                "skipping short chapter '{}' ({} chars, threshold {})",
                entry.title, char_count, min_chars
            );
            continue;
        }

        chapters.push(ParsedChapter {
            title: Some(entry.title.clone()),
            source_text: trimmed.to_string(),
            normalized_text: normalize_text(trimmed),
        });
    }

    chapters
}

// ---------------------------------------------------------------------------
// Spine-based extraction (fallback)
// ---------------------------------------------------------------------------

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
