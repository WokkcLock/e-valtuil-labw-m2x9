use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufReader, Read, Seek};
use std::ops::Range;
use std::path::{Path, PathBuf};

use epub::doc::{EpubDoc, NavPoint};
use quick_xml::Reader;
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use scraper::{ElementRef, Html, Node};

use super::dom_purifier::{self, NormalizerProfile, ResolvedImage};
use super::image_dim;
use super::normalize::normalize_text;
use super::{ExtractedAsset, ParseResult, ParsedChapter};
use crate::doc_ir::{ChapterDocument, ChapterKind, DocBlock, strip_micro_markup};
use crate::error::AppError;

const PROFILE_SAMPLE_MAX_SPINE_FILES: usize = 16;
const PROFILE_SAMPLE_TARGET_PAGES: usize = 3;
const PROFILE_SAMPLE_MIN_CHARS: usize = 30;
const PROFILE_SAMPLE_CHAR_CAP: usize = 600;
const FALLBACK_TITLE_MAX_CHARS: usize = 100;

/// 扁平化后的 TOC 条目（章节边界）
#[derive(Clone)]
struct TocEntry {
    title: String,
    resource_path: PathBuf,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct OpfHints {
    dc_language: Option<String>,
    opf_dir: PathBuf,
    body_start_path: Option<PathBuf>,
}

pub async fn parse_epub(path: &Path) -> crate::error::AppResult<ParseResult> {
    let mut doc: EpubDoc<BufReader<std::fs::File>> = EpubDoc::new(path)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to open epub: {}", e)))?;

    let title = doc
        .mdata("title")
        .map(|m| m.value.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Unknown")
                .to_string()
        });
    let author = doc
        .mdata("creator")
        .map(|m| m.value.trim().to_string())
        .filter(|s| !s.is_empty());
    let cover_data = doc.get_cover().map(|(data, _mime)| data);

    // 1. 解析 OPF 提示（dc:language 与 guide type="text" 正文起点）
    let opf_hints = read_opf_hints(path);
    let dc_lang = opf_hints
        .dc_language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            doc.mdata("language")
                .map(|m| m.value.trim().to_string())
                .filter(|s| !s.is_empty())
        });

    if let Some(ref p) = opf_hints.body_start_path {
        tracing::debug!("OPF guide body start: {:?}", p);
    }

    let spine_paths: Vec<PathBuf> = doc
        .spine
        .iter()
        .filter_map(|item| doc.resources.get(&item.idref).map(|r| r.path.clone()))
        .collect();

    // 2. 自动探测整书语言方言配置（NormalizerProfile）
    let profile = detect_book_profile(&mut doc, &spine_paths, dc_lang.as_deref());
    let detected_language = profile.language_name().map(ToString::to_string);

    // 3. 按 TOC + Spine（或 Spine 兜底）提取章节并去重收集插图资源
    let mut collector = AssetCollector::new(opf_hints.opf_dir.clone());

    let chapters = if !doc.toc.is_empty() {
        let entries = flatten_toc(&doc.toc);
        let entries = normalize_toc_paths(entries, &doc);
        if entries.is_empty() {
            tracing::warn!("TOC entries all invalid, falling back to spine");
            extract_spine_chapters(
                &mut doc,
                &spine_paths,
                opf_hints.body_start_path.as_deref(),
                profile,
                &mut collector,
            )
        } else {
            extract_toc_spine_chapters(
                &mut doc,
                &spine_paths,
                entries,
                opf_hints.body_start_path.as_deref(),
                profile,
                &mut collector,
            )
        }
    } else {
        tracing::info!("no TOC found, using spine for chapter extraction");
        extract_spine_chapters(
            &mut doc,
            &spine_paths,
            opf_hints.body_start_path.as_deref(),
            profile,
            &mut collector,
        )
    };

    // 4. 零孤儿资源不变量：仅保留在最终章节 DocBlock::Illustration 中实际被引用的资产
    collector.prune_orphans(&chapters);

    Ok(ParseResult {
        title,
        author,
        detected_language,
        chapters,
        cover_data,
        assets: collector.assets,
    })
}

// ---------------------------------------------------------------------------
// 路径规范化与 URL 百分号解码
// ---------------------------------------------------------------------------

fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                decode_hex_nibble(bytes[i + 1]),
                decode_hex_nibble(bytes[i + 2]),
            )
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn normalize_zip_path_segments(raw: &str) -> Option<String> {
    let replaced = raw.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn is_external_or_data_href(href: &str) -> bool {
    if href.contains("://") || href.starts_with("//") {
        return true;
    }
    if let Some((scheme, _)) = href.split_once(':') {
        let s = scheme.trim();
        if s.eq_ignore_ascii_case("data")
            || s.eq_ignore_ascii_case("mailto")
            || s.eq_ignore_ascii_case("javascript")
            || s.eq_ignore_ascii_case("tel")
        {
            return true;
        }
    }
    false
}

/// 将相对或根相对 `href`（去除 `#fragment` / `?query`、忽略 `data:` / `://`、
/// 可选百分号解码）解析并规范化为 EPUB ZIP 内的相对路径。
fn normalize_zip_rel_path(base_dir: &Path, raw_href: &str, decode_percent: bool) -> Option<String> {
    let trimmed = raw_href.trim();
    if trimmed.is_empty() || is_external_or_data_href(trimmed) {
        return None;
    }
    let clean = trimmed.split(['#', '?']).next().unwrap_or(trimmed).trim();
    if clean.is_empty() {
        return None;
    }
    let decoded: Cow<'_, str> = if decode_percent {
        Cow::Owned(percent_decode(clean))
    } else {
        Cow::Borrowed(clean)
    };
    let unified = decoded.replace('\\', "/");
    if unified.starts_with('/') {
        normalize_zip_path_segments(&unified)
    } else {
        let raw_base = base_dir.to_string_lossy();
        let decoded_base: Cow<'_, str> = if decode_percent {
            Cow::Owned(percent_decode(&raw_base))
        } else {
            raw_base
        };
        let base_str = decoded_base.replace('\\', "/");
        if base_str.is_empty() {
            normalize_zip_path_segments(&unified)
        } else {
            let combined = format!("{}/{}", base_str, unified);
            normalize_zip_path_segments(&combined)
        }
    }
}

fn normalize_path_for_match(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let clean = raw.split(['#', '?']).next().unwrap_or(&raw).trim();
    let decoded = percent_decode(clean);
    normalize_zip_path_segments(&decoded).unwrap_or_else(|| decoded.replace('\\', "/"))
}

// ---------------------------------------------------------------------------
// OPF 元信息与 guide 正文起点解析（quick-xml）
// ---------------------------------------------------------------------------

fn read_opf_hints(epub_path: &Path) -> OpfHints {
    let Ok(file) = std::fs::File::open(epub_path) else {
        return OpfHints::default();
    };
    let Ok(mut archive) = zip::ZipArchive::new(BufReader::new(file)) else {
        return OpfHints::default();
    };

    let opf_path_raw = {
        let Ok(mut container) = archive.by_name("META-INF/container.xml") else {
            return OpfHints::default();
        };
        let mut buf = String::new();
        if container.read_to_string(&mut buf).is_err() {
            return OpfHints::default();
        }
        let Some(p) = parse_opf_path_from_container(&buf) else {
            return OpfHints::default();
        };
        p
    };

    let opf_candidates = [
        opf_path_raw.clone(),
        normalize_zip_path_segments(&opf_path_raw).unwrap_or_default(),
        normalize_zip_path_segments(&percent_decode(&opf_path_raw)).unwrap_or_default(),
    ];

    let mut opf_used_path = None;
    let mut opf_content = String::new();
    for candidate in &opf_candidates {
        if candidate.is_empty() {
            continue;
        }
        if let Ok(mut opf_file) = archive.by_name(candidate) {
            if opf_file.read_to_string(&mut opf_content).is_ok() {
                opf_used_path = Some(candidate.clone());
                break;
            }
            opf_content.clear();
        }
    }

    let Some(used_path) = opf_used_path else {
        return OpfHints::default();
    };

    let opf_dir = PathBuf::from(&used_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();

    let mut hints = parse_opf_hints(&opf_content, &opf_dir);
    hints.opf_dir = opf_dir;
    hints
}

fn parse_opf_path_from_container(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                if e.local_name().as_ref().eq_ignore_ascii_case(b"rootfile") {
                    for attr in e.attributes().with_checks(false).flatten() {
                        if attr
                            .key
                            .local_name()
                            .as_ref()
                            .eq_ignore_ascii_case(b"full-path")
                            && let Ok(val) = attr.normalized_value(XmlVersion::default())
                        {
                            let trimmed = val.trim();
                            if !trimmed.is_empty() {
                                return Some(trimmed.to_string());
                            }
                        }
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    None
}

fn parse_opf_hints(opf_xml: &str, opf_dir: &Path) -> OpfHints {
    let mut hints = OpfHints {
        opf_dir: opf_dir.to_path_buf(),
        ..Default::default()
    };
    let mut reader = Reader::from_str(opf_xml);
    let mut metadata_depth = 0usize;
    let mut guide_depth = 0usize;
    let mut in_language = false;
    let mut lang_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let local = e.local_name();
                let name = local.as_ref();
                if name.eq_ignore_ascii_case(b"metadata") {
                    metadata_depth += 1;
                } else if name.eq_ignore_ascii_case(b"guide") {
                    guide_depth += 1;
                } else if metadata_depth > 0 && name.eq_ignore_ascii_case(b"language") {
                    in_language = true;
                    lang_buf.clear();
                } else if guide_depth > 0
                    && name.eq_ignore_ascii_case(b"reference")
                    && hints.body_start_path.is_none()
                    && let Some(path) = extract_guide_text_path(e, opf_dir)
                {
                    hints.body_start_path = Some(path);
                }
            }
            Ok(Event::Empty(ref e)) => {
                if guide_depth > 0
                    && e.local_name().as_ref().eq_ignore_ascii_case(b"reference")
                    && hints.body_start_path.is_none()
                    && let Some(path) = extract_guide_text_path(e, opf_dir)
                {
                    hints.body_start_path = Some(path);
                }
            }
            Ok(Event::Text(ref e)) => {
                if in_language && let Ok(text) = e.decode() {
                    lang_buf.push_str(&text);
                }
            }
            Ok(Event::CData(ref e)) => {
                if in_language && let Ok(text) = e.decode() {
                    lang_buf.push_str(&text);
                }
            }
            Ok(Event::End(ref e)) => {
                let local = e.local_name();
                let name = local.as_ref();
                if in_language && name.eq_ignore_ascii_case(b"language") {
                    in_language = false;
                    let trimmed = lang_buf.trim();
                    if !trimmed.is_empty() {
                        let should_replace = match hints.dc_language.as_deref() {
                            None => true,
                            Some(prev) => {
                                prev.eq_ignore_ascii_case("und")
                                    && !trimmed.eq_ignore_ascii_case("und")
                            }
                        };
                        if should_replace {
                            hints.dc_language = Some(trimmed.to_string());
                        }
                    }
                } else if name.eq_ignore_ascii_case(b"metadata") {
                    metadata_depth = metadata_depth.saturating_sub(1);
                } else if name.eq_ignore_ascii_case(b"guide") {
                    guide_depth = guide_depth.saturating_sub(1);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    hints
}

fn extract_guide_text_path(e: &BytesStart<'_>, opf_dir: &Path) -> Option<PathBuf> {
    let mut ref_type: Option<String> = None;
    let mut ref_href: Option<String> = None;
    for attr in e.attributes().with_checks(false).flatten() {
        let local = attr.key.local_name();
        let key = local.as_ref();
        if key.eq_ignore_ascii_case(b"type") {
            if let Ok(val) = attr.normalized_value(XmlVersion::default()) {
                ref_type = Some(val.trim().to_string());
            }
        } else if key.eq_ignore_ascii_case(b"href")
            && let Ok(val) = attr.normalized_value(XmlVersion::default())
        {
            ref_href = Some(val.trim().to_string());
        }
    }
    if !ref_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("text"))
    {
        return None;
    }
    let href = ref_href?;
    let normalized = normalize_zip_rel_path(opf_dir, &href, true)?;
    Some(PathBuf::from(normalized))
}

// ---------------------------------------------------------------------------
// 整书 NormalizerProfile 采样探测
// ---------------------------------------------------------------------------

fn detect_book_profile<R: Read + Seek>(
    doc: &mut EpubDoc<R>,
    spine_paths: &[PathBuf],
    dc_lang: Option<&str>,
) -> NormalizerProfile {
    let from_meta = dom_purifier::detect_profile(dc_lang, &[]);
    if from_meta != NormalizerProfile::Generic {
        return from_meta;
    }

    let mut samples: Vec<String> = Vec::new();
    for path in spine_paths.iter().take(PROFILE_SAMPLE_MAX_SPINE_FILES) {
        if samples.len() >= PROFILE_SAMPLE_TARGET_PAGES {
            break;
        }
        let Some(bytes) = doc.get_resource_by_path(path) else {
            continue;
        };
        let html = String::from_utf8_lossy(&bytes);
        let text = extract_visible_sample_text(&html);
        let non_ws_count = text.chars().filter(|c| !c.is_whitespace()).count();
        if non_ws_count > PROFILE_SAMPLE_MIN_CHARS {
            samples.push(text);
        }
    }
    let refs: Vec<&str> = samples.iter().map(String::as_str).collect();
    dom_purifier::detect_profile(dc_lang, &refs)
}

fn extract_visible_sample_text(xhtml: &str) -> String {
    let doc = Html::parse_document(xhtml);
    let body = find_body_or_root(&doc);
    let mut out = String::new();
    let mut non_ws = 0usize;
    let mut stack = vec![body.children()];

    while let Some(children) = stack.last_mut() {
        if non_ws >= PROFILE_SAMPLE_CHAR_CAP {
            break;
        }
        if let Some(child) = children.next() {
            match child.value() {
                Node::Text(t) => {
                    for ch in t.chars() {
                        out.push(ch);
                        if !ch.is_whitespace() {
                            non_ws += 1;
                            if non_ws >= PROFILE_SAMPLE_CHAR_CAP {
                                break;
                            }
                        }
                    }
                }
                Node::Element(_) => {
                    if let Some(el) = ElementRef::wrap(child) {
                        let tag = el.value().name();
                        if !is_sample_ignored_tag(tag) {
                            stack.push(el.children());
                        }
                    }
                }
                _ => {}
            }
        } else {
            stack.pop();
        }
    }
    out
}

fn find_body_or_root(doc: &Html) -> ElementRef<'_> {
    let root = doc.root_element();
    let mut stack = vec![root.children()];
    while let Some(children) = stack.last_mut() {
        if let Some(child) = children.next() {
            if let Some(el) = ElementRef::wrap(child) {
                let tag = el.value().name();
                if tag.eq_ignore_ascii_case("body") {
                    return el;
                }
                if !is_sample_ignored_tag(tag) {
                    stack.push(el.children());
                }
            }
        } else {
            stack.pop();
        }
    }
    root
}

fn is_sample_ignored_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("head")
        || tag.eq_ignore_ascii_case("script")
        || tag.eq_ignore_ascii_case("style")
        || tag.eq_ignore_ascii_case("noscript")
        || tag.eq_ignore_ascii_case("meta")
        || tag.eq_ignore_ascii_case("link")
        || tag.eq_ignore_ascii_case("title")
        || tag.eq_ignore_ascii_case("rt")
        || tag.eq_ignore_ascii_case("rp")
        || tag.eq_ignore_ascii_case("svg")
}

// ---------------------------------------------------------------------------
// 去重插图收集器（零孤儿资产保证）
// ---------------------------------------------------------------------------

struct AssetCollector {
    opf_dir: PathBuf,
    by_zip_path: HashMap<String, Option<ResolvedImage>>,
    assets: Vec<ExtractedAsset>,
    next_seq: u32,
}

impl AssetCollector {
    fn new(opf_dir: PathBuf) -> Self {
        Self {
            opf_dir,
            by_zip_path: HashMap::new(),
            assets: Vec::new(),
            next_seq: 1,
        }
    }

    fn resolve<R: Read + Seek>(
        &mut self,
        doc: &mut EpubDoc<R>,
        base_dir: &Path,
        raw_href: &str,
    ) -> Option<ResolvedImage> {
        let decoded_path = normalize_zip_rel_path(base_dir, raw_href, true)?;
        if let Some(cached) = self.by_zip_path.get(&decoded_path) {
            return cached.clone();
        }

        let mut candidates = vec![decoded_path.clone()];
        if let Some(raw_norm) = normalize_zip_rel_path(base_dir, raw_href, false)
            && raw_norm != decoded_path
        {
            if let Some(cached) = self.by_zip_path.get(&raw_norm) {
                let res = cached.clone();
                self.by_zip_path.insert(decoded_path, res.clone());
                return res;
            }
            candidates.push(raw_norm);
        }
        // Root-relative href fallback against OPF directory when ZIP root lookup misses
        if raw_href.trim().starts_with('/')
            && !self.opf_dir.as_os_str().is_empty()
            && let Some(stripped) = raw_href.trim().strip_prefix('/')
            && let Some(opf_joined) = normalize_zip_rel_path(&self.opf_dir, stripped, true)
            && !candidates.contains(&opf_joined)
        {
            candidates.push(opf_joined);
        }

        let mut found: Option<(String, Vec<u8>)> = None;
        for cand in &candidates {
            let trimmed_cand = cand.trim_start_matches('/');
            if let Some(bytes) = doc.get_resource_by_path(Path::new(trimmed_cand)) {
                found = Some((trimmed_cand.to_string(), bytes));
                break;
            }
        }

        let Some((resolved_zip_path, bytes)) = found else {
            tracing::warn!(
                zip_path = %decoded_path,
                href = raw_href,
                "missing image resource in EPUB"
            );
            self.by_zip_path.insert(decoded_path, None);
            return None;
        };

        if let Some(cached) = self.by_zip_path.get(&resolved_zip_path) {
            let res = cached.clone();
            self.by_zip_path.insert(decoded_path, res.clone());
            return res;
        }

        if bytes.is_empty() {
            tracing::warn!(
                zip_path = %resolved_zip_path,
                href = raw_href,
                "skipping empty image resource in EPUB"
            );
            self.by_zip_path.insert(decoded_path, None);
            self.by_zip_path.insert(resolved_zip_path, None);
            return None;
        }

        let mime = image_dim::detect_image_mime(&resolved_zip_path, &bytes);
        let ext = match mime {
            "image/png" => "png",
            "image/gif" => "gif",
            "image/webp" => "webp",
            "image/svg+xml" => "svg",
            _ => "jpg",
        };
        let dims = image_dim::probe_image_dimensions(&bytes);
        if dims.is_none() && mime != "image/svg+xml" {
            tracing::warn!(
                zip_path = %resolved_zip_path,
                mime = mime,
                "failed to probe image dimensions for non-SVG asset"
            );
        }
        let width = dims.map(|(w, _)| w);
        let height = dims.map(|(_, h)| h);

        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let asset_name = format!("asset_{:04}.{}", seq, ext);

        self.assets.push(ExtractedAsset {
            asset_name: asset_name.clone(),
            original_zip_path: resolved_zip_path.clone(),
            mime_type: mime.to_string(),
            width,
            height,
            data: bytes,
        });

        let resolved = ResolvedImage {
            asset_name,
            width,
            height,
        };
        self.by_zip_path
            .insert(decoded_path, Some(resolved.clone()));
        self.by_zip_path
            .insert(resolved_zip_path, Some(resolved.clone()));
        Some(resolved)
    }

    fn prune_orphans(&mut self, chapters: &[ParsedChapter]) {
        let referenced: HashSet<&str> = chapters
            .iter()
            .flat_map(|ch| ch.doc.blocks.iter())
            .filter_map(|block| match block {
                DocBlock::Illustration { asset, .. } => Some(asset.as_str()),
                _ => None,
            })
            .collect();
        self.assets
            .retain(|asset| referenced.contains(asset.asset_name.as_str()));
    }
}

// ---------------------------------------------------------------------------
// ChapterKind 分类与奥付/版权页判定（Spec §4.2）
// ---------------------------------------------------------------------------

fn is_tail_spine(start_idx: usize, end_idx: usize, total_spine: usize) -> bool {
    if total_spine == 0 {
        return false;
    }
    end_idx >= total_spine
        || (total_spine >= 4 && start_idx.saturating_add(2) >= total_spine)
        || (total_spine >= 6 && start_idx.saturating_add(3) >= total_spine)
}

fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(n.len())
        .any(|w| w.eq_ignore_ascii_case(n))
}

fn is_colophon_or_copyright(plain_text: &str) -> bool {
    // Japanese colophon keywords (>= 2 hits, including "発行所" && "ISBN")
    const JA_KEYWORDS: &[&str] = &[
        "発行所",
        "発行者",
        "発行人",
        "印刷所",
        "奥付",
        "ISBN",
        "無断転載",
    ];
    let ja_hits = JA_KEYWORDS
        .iter()
        .filter(|kw| {
            if kw.is_ascii() {
                contains_ascii_ignore_case(plain_text, kw)
            } else {
                plain_text.contains(**kw)
            }
        })
        .count();
    if ja_hits >= 2 {
        return true;
    }

    // English copyright / colophon keywords (case-insensitive, >= 2 hits)
    const EN_KEYWORDS: &[&str] = &[
        "all rights reserved",
        "published by",
        "isbn",
        "copyright ©",
        "copyright (c)",
    ];
    let en_hits = EN_KEYWORDS
        .iter()
        .filter(|kw| contains_ascii_ignore_case(plain_text, kw))
        .count();
    en_hits >= 2
}

fn classify_chapter_kind(
    blocks: &[DocBlock],
    plain_text: &str,
    has_body_start_guide: bool,
    is_before_body_start: bool,
    is_tail_spine: bool,
) -> Option<ChapterKind> {
    let has_illustration = blocks
        .iter()
        .any(|b| matches!(b, DocBlock::Illustration { .. }));
    let char_count = plain_text.chars().filter(|c| !c.is_whitespace()).count();

    if !has_illustration && char_count == 0 {
        return None;
    }
    if has_illustration && char_count <= 30 {
        return Some(ChapterKind::Illustration);
    }
    if is_before_body_start {
        return Some(ChapterKind::Meta);
    }
    if is_tail_spine && char_count < 800 && is_colophon_or_copyright(plain_text) {
        return Some(ChapterKind::Meta);
    }
    if !has_body_start_guide && !has_illustration && char_count < 200 {
        return Some(ChapterKind::Meta);
    }
    Some(ChapterKind::Story)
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
    let path_str = nav.content.to_string_lossy();
    let clean = path_str.split(['#', '?']).next().unwrap_or(&path_str);
    entries.push(TocEntry {
        title: nav.label.clone(),
        resource_path: PathBuf::from(clean),
    });
    for child in &nav.children {
        flatten_navpoint(child, entries);
    }
}

/// 过滤掉资源不存在的条目，并按规范化资源路径去重（同路径只保留第一个标题）
fn normalize_toc_paths<R: Read + Seek>(
    entries: Vec<TocEntry>,
    doc: &EpubDoc<R>,
) -> Vec<TocEntry> {
    let existing_norm: HashSet<String> = doc
        .resources
        .values()
        .map(|r| normalize_path_for_match(&r.path))
        .collect();
    let mut seen = HashSet::new();
    entries
        .into_iter()
        .filter(|e| {
            let norm = normalize_path_for_match(&e.resource_path);
            if !existing_norm.contains(&norm) {
                tracing::debug!(
                    "TOC entry '{}' references missing resource: {:?}",
                    e.title,
                    e.resource_path
                );
                return false;
            }
            seen.insert(norm)
        })
        .collect()
}

fn find_spine_index(
    spine_paths: &[PathBuf],
    spine_norm_paths: &[String],
    target: &Path,
) -> Option<usize> {
    if let Some(pos) = spine_paths.iter().position(|p| p == target) {
        return Some(pos);
    }
    let norm = normalize_path_for_match(target);
    spine_norm_paths.iter().position(|p| p == &norm)
}

// ---------------------------------------------------------------------------
// 章节构建（多 Spine 页合并、重排 idx、不变量校验）
// ---------------------------------------------------------------------------

fn reindex_blocks(blocks: &mut [DocBlock]) {
    for (i, block) in blocks.iter_mut().enumerate() {
        let idx = u32::try_from(i).unwrap_or(u32::MAX);
        match block {
            DocBlock::Heading { idx: b_idx, .. }
            | DocBlock::Paragraph { idx: b_idx, .. }
            | DocBlock::SceneBreak { idx: b_idx, .. }
            | DocBlock::Illustration { idx: b_idx, .. } => *b_idx = idx,
        }
    }
}

fn make_unique_fn_id(
    base: &str,
    page_ordinal: usize,
    existing: &BTreeMap<String, String>,
    page_keys: &HashSet<String>,
) -> String {
    let mut attempt = 0usize;
    loop {
        let suffix = if attempt == 0 {
            format!("_p{}", page_ordinal)
        } else {
            format!("_p{}_{}", page_ordinal, attempt)
        };
        let max_prefix = 64usize.saturating_sub(suffix.len());
        let prefix: String = base.chars().take(max_prefix).collect();
        let candidate = format!("{}{}", prefix, suffix);
        if !existing.contains_key(&candidate) && !page_keys.contains(&candidate) {
            return candidate;
        }
        attempt += 1;
    }
}

fn rewrite_fn_refs_single_pass(text: &str, remapped: &HashMap<String, String>) -> String {
    const PREFIX: &str = "<sup data-fn=\"";
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(rel_pos) = text[cursor..].find(PREFIX) {
        let tag_start = cursor + rel_pos;
        let id_start = tag_start + PREFIX.len();
        if let Some(id_end_rel) = text[id_start..].find('"') {
            let id_end = id_start + id_end_rel;
            let after_quote = id_end + 1;
            if text[after_quote..].starts_with('>') {
                let old_id = &text[id_start..id_end];
                out.push_str(&text[cursor..id_start]);
                if let Some(new_id) = remapped.get(old_id) {
                    out.push_str(new_id);
                } else {
                    out.push_str(old_id);
                }
                out.push_str("\">");
                cursor = after_quote + 1;
                continue;
            }
        }
        out.push_str(&text[cursor..id_start]);
        cursor = id_start;
    }
    out.push_str(&text[cursor..]);
    out
}

fn merge_spine_page(
    target_blocks: &mut Vec<DocBlock>,
    target_footnotes: &mut BTreeMap<String, String>,
    mut page: dom_purifier::PurifiedSpinePage,
    page_ordinal: usize,
) {
    let page_keys: HashSet<String> = page.footnotes.keys().cloned().collect();
    let mut remapped: HashMap<String, String> = HashMap::new();
    for (fn_id, body) in page.footnotes {
        match target_footnotes.get(&fn_id) {
            None => {
                target_footnotes.insert(fn_id, body);
            }
            Some(existing) if existing == &body => {}
            Some(_) => {
                let new_id = make_unique_fn_id(&fn_id, page_ordinal, target_footnotes, &page_keys);
                target_footnotes.insert(new_id.clone(), body);
                remapped.insert(fn_id, new_id);
            }
        }
    }
    if !remapped.is_empty() {
        for block in &mut page.blocks {
            let text_opt = match block {
                DocBlock::Heading { text, .. } | DocBlock::Paragraph { text, .. } => Some(text),
                DocBlock::Illustration {
                    caption: Some(cap), ..
                } => Some(cap),
                _ => None,
            };
            if let Some(text) = text_opt
                && text.contains("<sup data-fn=\"")
            {
                *text = rewrite_fn_refs_single_pass(text, &remapped);
            }
        }
    }
    target_blocks.extend(page.blocks);
}

fn derive_fallback_title(
    blocks: &[DocBlock],
    source_text: &str,
    kind: ChapterKind,
    chapter_ordinal_1based: usize,
    allow_generic_label: bool,
) -> Option<String> {
    let from_heading = blocks.iter().find_map(|b| match b {
        DocBlock::Heading { text, .. } => {
            let plain = strip_micro_markup(text);
            let trimmed = plain.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        _ => None,
    });
    let raw = from_heading.or_else(|| {
        source_text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(ToString::to_string)
    });
    if let Some(title) = raw {
        if title.chars().count() > FALLBACK_TITLE_MAX_CHARS {
            Some(title.chars().take(FALLBACK_TITLE_MAX_CHARS).collect())
        } else {
            Some(title)
        }
    } else if allow_generic_label && kind != ChapterKind::Illustration {
        Some(format!("Chapter {}", chapter_ordinal_1based))
    } else {
        None
    }
}

struct ChapterBuildCtx<'a> {
    spine_paths: &'a [PathBuf],
    body_spine_start: Option<usize>,
    profile: NormalizerProfile,
    allow_generic_label: bool,
}

fn build_chapter_from_spine_range<R: Read + Seek>(
    doc: &mut EpubDoc<R>,
    ctx: &ChapterBuildCtx<'_>,
    range: Range<usize>,
    explicit_title: Option<&str>,
    collector: &mut AssetCollector,
) -> Option<ParsedChapter> {
    if range.start >= range.end || range.end > ctx.spine_paths.len() {
        return None;
    }

    let mut chapter_blocks: Vec<DocBlock> = Vec::new();
    let mut chapter_footnotes: BTreeMap<String, String> = BTreeMap::new();
    let mut next_quote_group = 1u32;

    for (page_ordinal, spine_idx) in range.clone().enumerate() {
        let spine_path = &ctx.spine_paths[spine_idx];
        let Some(bytes) = doc.get_resource_by_path(spine_path) else {
            continue;
        };
        let xhtml = String::from_utf8_lossy(&bytes);
        let xhtml_clean = xhtml.trim_start_matches('\u{FEFF}');
        let base_dir = spine_path.parent().unwrap_or_else(|| Path::new(""));
        let mut resolve_img = |href: &str| collector.resolve(doc, base_dir, href);
        let page = dom_purifier::purify_xhtml(
            xhtml_clean,
            ctx.profile,
            &mut next_quote_group,
            &mut resolve_img,
        );
        merge_spine_page(
            &mut chapter_blocks,
            &mut chapter_footnotes,
            page,
            page_ordinal,
        );
    }

    reindex_blocks(&mut chapter_blocks);

    let mut final_doc = ChapterDocument::new(ChapterKind::Story, chapter_blocks, chapter_footnotes);
    let source_text = final_doc.to_plain_text();
    let has_body_start_guide = ctx.body_spine_start.is_some();
    let is_before_body_start = ctx.body_spine_start.is_some_and(|bs| range.start < bs);
    let is_tail = is_tail_spine(range.start, range.end, ctx.spine_paths.len());

    let kind = classify_chapter_kind(
        &final_doc.blocks,
        &source_text,
        has_body_start_guide,
        is_before_body_start,
        is_tail,
    )?;
    final_doc.kind = kind;

    if let Err(err) = final_doc.validate_invariants() {
        tracing::warn!(
            error = %err,
            title = ?explicit_title,
            spine_range = ?range,
            "chapter failed doc_ir invariants; skipping"
        );
        return None;
    }

    let title = explicit_title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            derive_fallback_title(
                &final_doc.blocks,
                &source_text,
                kind,
                range.start + 1,
                ctx.allow_generic_label,
            )
        });
    let normalized_text = normalize_text(&source_text);

    Some(ParsedChapter {
        title,
        source_text,
        normalized_text,
        doc: final_doc,
    })
}

// ---------------------------------------------------------------------------
// TOC + Spine 联合提取（核心逻辑）
// ---------------------------------------------------------------------------

fn extract_toc_spine_chapters<R: Read + Seek>(
    doc: &mut EpubDoc<R>,
    spine_paths: &[PathBuf],
    toc_entries: Vec<TocEntry>,
    body_start_path: Option<&Path>,
    profile: NormalizerProfile,
    collector: &mut AssetCollector,
) -> Vec<ParsedChapter> {
    let spine_norm_paths: Vec<String> = spine_paths
        .iter()
        .map(|p| normalize_path_for_match(p))
        .collect();

    // 找每个 TOC 条目在 spine 中的起始索引，稳定排序并按 spine 索引去重，防止乱序/重复引发越界或重叠
    let mut toc_spine_indices: Vec<(usize, &TocEntry)> = toc_entries
        .iter()
        .filter_map(|entry| {
            let idx = find_spine_index(spine_paths, &spine_norm_paths, &entry.resource_path)?;
            Some((idx, entry))
        })
        .collect();

    if toc_spine_indices.is_empty() {
        tracing::warn!("no TOC entries matched spine, falling back to spine extraction");
        return extract_spine_chapters(doc, spine_paths, body_start_path, profile, collector);
    }

    toc_spine_indices.sort_by_key(|(idx, _)| *idx);
    toc_spine_indices.dedup_by_key(|(idx, _)| *idx);

    let body_spine_start: Option<usize> =
        body_start_path.and_then(|bp| find_spine_index(spine_paths, &spine_norm_paths, bp));

    if let Some(idx) = body_spine_start {
        tracing::debug!("body start at spine[{}]: {:?}", idx, body_start_path);
    } else if body_start_path.is_some() {
        tracing::debug!("guide body start not found in spine, will use non-guide classification");
    }

    let ctx = ChapterBuildCtx {
        spine_paths,
        body_spine_start,
        profile,
        allow_generic_label: false,
    };

    let mut chapters = Vec::new();

    // 检查首个 TOC 条目之前的 spine 页（0..first_toc_spine），保留未编目口絵/封面插图页
    let first_toc_spine = toc_spine_indices[0].0;
    for spine_idx in 0..first_toc_spine {
        if let Some(ch) = build_chapter_from_spine_range(
            doc,
            &ctx,
            spine_idx..spine_idx + 1,
            None,
            collector,
        ) && ch.doc.kind == ChapterKind::Illustration
        {
            chapters.push(ch);
        }
    }

    for i in 0..toc_spine_indices.len() {
        let (start_idx, entry) = toc_spine_indices[i];
        let end_idx = toc_spine_indices
            .get(i + 1)
            .map(|(idx, _)| *idx)
            .unwrap_or(spine_paths.len());

        if end_idx <= start_idx {
            continue;
        }

        if let Some(ch) = build_chapter_from_spine_range(
            doc,
            &ctx,
            start_idx..end_idx,
            Some(entry.title.as_str()),
            collector,
        ) {
            chapters.push(ch);
        }
    }

    chapters
}

// ---------------------------------------------------------------------------
// Spine-based extraction (fallback)
// ---------------------------------------------------------------------------

fn extract_spine_chapters<R: Read + Seek>(
    doc: &mut EpubDoc<R>,
    spine_paths: &[PathBuf],
    body_start_path: Option<&Path>,
    profile: NormalizerProfile,
    collector: &mut AssetCollector,
) -> Vec<ParsedChapter> {
    let spine_norm_paths: Vec<String> = spine_paths
        .iter()
        .map(|p| normalize_path_for_match(p))
        .collect();
    let body_spine_start: Option<usize> =
        body_start_path.and_then(|bp| find_spine_index(spine_paths, &spine_norm_paths, bp));

    let ctx = ChapterBuildCtx {
        spine_paths,
        body_spine_start,
        profile,
        allow_generic_label: true,
    };

    let mut chapters = Vec::new();

    for spine_idx in 0..spine_paths.len() {
        if let Some(ch) = build_chapter_from_spine_range(
            doc,
            &ctx,
            spine_idx..spine_idx + 1,
            None,
            collector,
        ) {
            chapters.push(ch);
        }
    }

    if chapters.is_empty() {
        let fallback_text = "No text content could be extracted.";
        let mut fallback_doc =
            ChapterDocument::from_legacy_plain_text(Some("Unknown"), fallback_text);
        fallback_doc.kind = ChapterKind::Meta;
        chapters.push(ParsedChapter {
            title: Some("Unknown".to_string()),
            source_text: fallback_text.into(),
            normalized_text: normalize_text(fallback_text),
            doc: fallback_doc,
        });
    }

    chapters
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;
    use crate::doc_ir::{ChapterKind, DocBlock, IllustrationLayout};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempEpub {
        path: PathBuf,
    }

    impl TempEpub {
        fn build(files: &[(&str, &[u8])]) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "elab_epub_parser_test_{}_{}.epub",
                std::process::id(),
                id
            ));
            let file = std::fs::File::create(&path).expect("create temp epub");
            let mut writer = ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            for (name, bytes) in files {
                writer.start_file(*name, opts).expect("start zip entry");
                writer.write_all(bytes).expect("write zip entry");
            }
            writer.finish().expect("finish zip");
            Self { path }
        }
    }

    impl Drop for TempEpub {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn make_png(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(24);
        buf.extend_from_slice(b"\x89PNG\r\n\x1A\n");
        buf.extend_from_slice(&13u32.to_be_bytes());
        buf.extend_from_slice(b"IHDR");
        buf.extend_from_slice(&width.to_be_bytes());
        buf.extend_from_slice(&height.to_be_bytes());
        buf
    }

    fn assert_zero_orphan_assets(res: &ParseResult) {
        let referenced: HashSet<&str> = res
            .chapters
            .iter()
            .flat_map(|c| c.doc.blocks.iter())
            .filter_map(|b| match b {
                DocBlock::Illustration { asset, .. } => Some(asset.as_str()),
                _ => None,
            })
            .collect();
        let extracted: HashSet<&str> = res.assets.iter().map(|a| a.asset_name.as_str()).collect();
        assert_eq!(
            extracted.len(),
            res.assets.len(),
            "asset names must be unique"
        );
        assert_eq!(
            extracted, referenced,
            "extracted assets must exactly match referenced DocBlock::Illustration assets"
        );
    }

    #[tokio::test]
    async fn parses_kuchie_meta_story_and_colophon_cleanly() {
        let container_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

        let opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>テスト小説</dc:title>
    <dc:creator>著者太郎</dc:creator>
    <dc:language>ja</dc:language>
    <dc:identifier id="uid">urn:uuid:11111111-1111-1111-1111-111111111111</dc:identifier>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="kuchie" href="text/kuchie.xhtml" media-type="application/xhtml+xml"/>
    <item id="toc_page" href="text/toc_page.xhtml" media-type="application/xhtml+xml"/>
    <item id="blank" href="text/blank.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="colophon" href="text/colophon.xhtml" media-type="application/xhtml+xml"/>
    <item id="img_k01" href="image/k01.png" media-type="image/png"/>
    <item id="img_gaiji" href="image/gaiji.png" media-type="image/png"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="kuchie"/>
    <itemref idref="toc_page"/>
    <itemref idref="blank"/>
    <itemref idref="ch1"/>
    <itemref idref="colophon"/>
  </spine>
  <guide>
    <reference type="text" title="本文" href="text/ch1.xhtml#start"/>
  </guide>
</package>"#;

        let ncx = r#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="urn:uuid:11111111-1111-1111-1111-111111111111"/></head>
  <docTitle><text>テスト小説</text></docTitle>
  <navMap>
    <navPoint id="p1" playOrder="1"><navLabel><text>口絵</text></navLabel><content src="text/kuchie.xhtml"/></navPoint>
    <navPoint id="p2" playOrder="2"><navLabel><text>目次</text></navLabel><content src="text/toc_page.xhtml"/></navPoint>
    <navPoint id="p3" playOrder="3"><navLabel><text>空白</text></navLabel><content src="text/blank.xhtml"/></navPoint>
    <navPoint id="p4" playOrder="4"><navLabel><text>第一章</text></navLabel><content src="text/ch1.xhtml#start"/></navPoint>
    <navPoint id="p5" playOrder="5"><navLabel><text>奥付</text></navLabel><content src="text/colophon.xhtml"/></navPoint>
  </navMap>
</ncx>"#;

        let kuchie = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <body>
    <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 800 1200">
      <image width="800" height="1200" xlink:href="../image/k01.png"/>
    </svg>
  </body>
</html>"#;

        let toc_page = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <body>
    <h1>目次</h1>
    <p>第一章　はじまり</p>
  </body>
</html>"#;

        let blank = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <body><p>　  </p></body>
</html>"#;

        let ch1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <body>
    <h1 id="start">第一章</h1>
    <p>　<ruby>小鳩<rt>こばと</rt></ruby>はマカロンを食べた。</p>
    <p><img src="../image/gaiji.png"/></p>
  </body>
</html>"#;

        let colophon = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <body>
    <p>テスト小説</p>
    <p>発行所　株式会社サンプル出版</p>
    <p>ISBN 978-4-00-000000-0</p>
  </body>
</html>"#;

        let k01_png = make_png(800, 1200);
        let gaiji_png = make_png(24, 24);

        let epub = TempEpub::build(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container_xml.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/toc.ncx", ncx.as_bytes()),
            ("OEBPS/text/kuchie.xhtml", kuchie.as_bytes()),
            ("OEBPS/text/toc_page.xhtml", toc_page.as_bytes()),
            ("OEBPS/text/blank.xhtml", blank.as_bytes()),
            ("OEBPS/text/ch1.xhtml", ch1.as_bytes()),
            ("OEBPS/text/colophon.xhtml", colophon.as_bytes()),
            ("OEBPS/image/k01.png", &k01_png),
            ("OEBPS/image/gaiji.png", &gaiji_png),
        ]);

        let result = parse_epub(&epub.path).await.expect("parse_epub succeeds");
        assert_eq!(result.detected_language.as_deref(), Some("Japanese"));
        assert_eq!(
            result.assets.len(),
            1,
            "only k01.png should survive orphan pruning; 24x24 gaiji must be pruned"
        );
        assert_eq!(result.assets[0].width, Some(800));
        assert_eq!(result.assets[0].height, Some(1200));
        assert_eq!(result.assets[0].mime_type, "image/png");
        assert_eq!(result.assets[0].original_zip_path, "OEBPS/image/k01.png");

        let kinds: Vec<ChapterKind> = result.chapters.iter().map(|c| c.doc.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ChapterKind::Illustration,
                ChapterKind::Meta,
                ChapterKind::Story,
                ChapterKind::Meta,
            ]
        );

        for ch in &result.chapters {
            ch.doc
                .validate_invariants()
                .expect("chapter doc invariants");
        }
        assert_zero_orphan_assets(&result);

        assert!(matches!(
            &result.chapters[0].doc.blocks[0],
            DocBlock::Illustration {
                asset,
                width: Some(800),
                height: Some(1200),
                layout: IllustrationLayout::FullPage,
                ..
            } if asset == &result.assets[0].asset_name
        ));

        let story = &result.chapters[2];
        assert_eq!(story.source_text, "第一章\n小鳩はマカロンを食べた。");
        assert_eq!(story.doc.to_plain_text(), story.source_text);
    }

    #[tokio::test]
    async fn real_shoshimin_epub_preserves_story_chapters_without_rt_leakage() {
        let datasets_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../bench/datasets");
        let src_path = datasets_dir.join("shoshimin-src.epub");
        assert!(
            src_path.exists(),
            "expected dataset at {}",
            src_path.display()
        );

        let src = parse_epub(&src_path)
            .await
            .expect("parse shoshimin-src.epub");
        assert_eq!(src.detected_language.as_deref(), Some("Japanese"));
        for ch in &src.chapters {
            ch.doc
                .validate_invariants()
                .expect("shoshimin-src chapter invariants");
        }
        assert_zero_orphan_assets(&src);

        let story_chapters: Vec<&ParsedChapter> = src
            .chapters
            .iter()
            .filter(|c| c.doc.kind == ChapterKind::Story)
            .collect();
        assert!(
            story_chapters.len() >= 4,
            "expected >= 4 Story chapters, got {}",
            story_chapters.len()
        );

        let ch0 = story_chapters[0];
        let lines: HashSet<&str> = ch0.source_text.lines().collect();
        for num in ["１", "２", "３", "４", "５", "６"] {
            assert!(
                lines.contains(num),
                "Story Ch.0 missing subsection header line {}",
                num
            );
        }
        assert!(ch0.source_text.contains("木良市"));
        assert!(ch0.source_text.contains("小佐内"));
        assert!(ch0.source_text.contains("煉瓦"));
        for leaked in ["木き良ら", "小お佐さ内ない", "煉れん瓦が", "窮きゆう地ち", "真しん鍮ちゆう"] {
            assert!(
                !ch0.source_text.contains(leaked),
                "furigana leaked into Story Ch.0: {}",
                leaked
            );
        }

        let ref_path = datasets_dir.join("shoshimin-ref.epub");
        if ref_path.exists() {
            let ref_res = parse_epub(&ref_path)
                .await
                .expect("parse shoshimin-ref.epub");
            for ch in &ref_res.chapters {
                ch.doc
                    .validate_invariants()
                    .expect("shoshimin-ref chapter invariants");
            }
            assert_zero_orphan_assets(&ref_res);
            let ref_stories: Vec<&ParsedChapter> = ref_res
                .chapters
                .iter()
                .filter(|c| c.doc.kind == ChapterKind::Story)
                .collect();
            assert!(
                ref_stories.len() >= 4,
                "expected >= 4 Story chapters in shoshimin-ref, got {}",
                ref_stories.len()
            );
        }
    }

    #[tokio::test]
    async fn spine_fallback_and_unindexed_pre_toc_kuchie() {
        // Case A: Spine fallback (no TOC, no OPF guide) + English copyright tail page (> 200 chars)
        let container_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

        let opf_no_toc = br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>English Novel</dc:title>
    <dc:language>en-US</dc:language>
    <dc:identifier id="uid">urn:uuid:22222222-2222-2222-2222-222222222222</dc:identifier>
  </metadata>
  <manifest>
    <item id="p0" href="title.xhtml" media-type="application/xhtml+xml"/>
    <item id="p1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="p2" href="copyright.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="p0"/>
    <itemref idref="p1"/>
    <itemref idref="p2"/>
  </spine>
</package>"#;

        let title_xhtml = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>English Novel</h1><p>By Jane Doe</p></body></html>"#;
        let ch1_xhtml = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
<h1>Chapter One</h1>
<p>It was a bright cold day in April, and the clocks were striking thirteen. Outside the tall windows the wind swept down the narrow lane while everyone hurried indoors to escape the sudden autumn storm that had rolled across the harbor.</p>
<blockquote><p>Remember this letter well.</p></blockquote>
</body></html>"#;
        let copyright_xhtml = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
<p>Copyright © 2025 Example Press. All rights reserved. Published by Example Books LLC, New York. ISBN 978-0-123456-78-9. No part of this publication may be reproduced, stored in a retrieval system, or transmitted in any form or by any means without the prior written permission of the publisher.</p>
</body></html>"#;

        let epub_no_toc = TempEpub::build(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container_xml),
            ("content.opf", opf_no_toc),
            ("title.xhtml", title_xhtml),
            ("ch1.xhtml", ch1_xhtml),
            ("copyright.xhtml", copyright_xhtml.as_bytes()),
        ]);

        let res_a = parse_epub(&epub_no_toc.path)
            .await
            .expect("parse spine fallback epub");
        assert_eq!(res_a.detected_language.as_deref(), Some("English"));
        let kinds_a: Vec<ChapterKind> = res_a.chapters.iter().map(|c| c.doc.kind).collect();
        assert_eq!(
            kinds_a,
            vec![ChapterKind::Meta, ChapterKind::Story, ChapterKind::Meta]
        );
        for ch in &res_a.chapters {
            ch.doc.validate_invariants().expect("case A invariants");
        }
        assert!(res_a.chapters[1].doc.blocks.iter().any(|b| matches!(
            b,
            DocBlock::Paragraph {
                quote_group: Some(1),
                ..
            }
        )));

        // Case B: Unindexed pre-TOC kuchie + deduplicated percent-encoded image + out-of-order/dup TOC
        let opf_toc = br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Unindexed Kuchie Book</dc:title>
    <dc:identifier id="uid">urn:uuid:33333333-3333-3333-3333-333333333333</dc:identifier>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="kuchie" href="text/kuchie.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="text/ch2.xhtml" media-type="application/xhtml+xml"/>
    <item id="img1" href="images/kuchie%2001.png" media-type="image/png"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="kuchie"/>
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
  </spine>
</package>"#;

        // TOC omits kuchie (spine 0), lists ch2 before ch1, and duplicates ch1 with a fragment
        let ncx_out_of_order = br#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="urn:uuid:33333333-3333-3333-3333-333333333333"/></head>
  <docTitle><text>Unindexed Kuchie Book</text></docTitle>
  <navMap>
    <navPoint id="p2" playOrder="1"><navLabel><text>Chapter 2</text></navLabel><content src="text/ch2.xhtml"/></navPoint>
    <navPoint id="p1" playOrder="2"><navLabel><text>Chapter 1</text></navLabel><content src="text/ch1.xhtml"/></navPoint>
    <navPoint id="p1b" playOrder="3"><navLabel><text>Chapter 1 Part B</text></navLabel><content src="text/ch1.xhtml#sec2"/></navPoint>
  </navMap>
</ncx>"#;

        let kuchie_unindexed = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p><img class="fit" src="../images/kuchie%2001.png"/></p></body></html>"#;
        let long_body_1 = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Chapter 1</h1><p>This is the first chapter with plenty of English narrative prose so that it clearly exceeds two hundred non-whitespace characters without needing any OPF guide entry to classify it as a genuine Story chapter in our upgraded EPUB parsing pipeline.</p></body></html>"#;
        let long_body_2 = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Chapter 2</h1><p><img src="../images/kuchie%2001.png"/></p><p>This is the second chapter which reuses the exact same illustration asset path and also contains plenty of English narrative prose exceeding two hundred non-whitespace characters so it remains classified as a Story chapter.</p></body></html>"#;
        let kuchie_png = make_png(600, 900);

        let epub_kuchie = TempEpub::build(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container_xml),
            ("content.opf", opf_toc),
            ("toc.ncx", ncx_out_of_order),
            ("text/kuchie.xhtml", kuchie_unindexed),
            ("text/ch1.xhtml", long_body_1),
            ("text/ch2.xhtml", long_body_2),
            ("images/kuchie 01.png", &kuchie_png),
        ]);

        let res_b = parse_epub(&epub_kuchie.path)
            .await
            .expect("parse pre-toc kuchie epub");
        assert_eq!(res_b.detected_language.as_deref(), Some("English"));
        assert_eq!(res_b.assets.len(), 1, "shared image must be deduplicated");
        assert_eq!(res_b.assets[0].width, Some(600));
        assert_eq!(res_b.assets[0].height, Some(900));

        let kinds_b: Vec<ChapterKind> = res_b.chapters.iter().map(|c| c.doc.kind).collect();
        assert_eq!(
            kinds_b,
            vec![
                ChapterKind::Illustration,
                ChapterKind::Story,
                ChapterKind::Story
            ]
        );
        assert_eq!(res_b.chapters[1].title.as_deref(), Some("Chapter 1"));
        assert_eq!(res_b.chapters[2].title.as_deref(), Some("Chapter 2"));
        for ch in &res_b.chapters {
            ch.doc.validate_invariants().expect("case B invariants");
        }
        assert_zero_orphan_assets(&res_b);
    }

    #[test]
    fn opf_xml_parsing_handles_namespaces_entities_and_relative_paths() {
        let container = r#"<?xml version="1.0"?>
<ocf:container xmlns:ocf="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
  <ocf:rootfiles>
    <ocf:rootfile full-path="OEBPS/a&amp;b/content.opf" media-type="application/oebps-package+xml"/>
  </ocf:rootfiles>
</ocf:container>"#;
        assert_eq!(
            parse_opf_path_from_container(container).as_deref(),
            Some("OEBPS/a&b/content.opf")
        );

        let opf = r#"<?xml version="1.0"?>
<opf:package xmlns:opf="http://www.idpf.org/2007/opf" version="2.0">
  <opf:metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:language>und</dc:language>
    <dc:language>ja-JP</dc:language>
  </opf:metadata>
  <opf:guide>
    <opf:reference type="cover" href="cover.xhtml"/>
    <opf:reference type="text" href="../text/ch%201.xhtml#start?v=1"/>
  </opf:guide>
</opf:package>"#;
        let hints = parse_opf_hints(opf, Path::new("OEBPS/meta"));
        assert_eq!(hints.dc_language.as_deref(), Some("ja-JP"));
        assert_eq!(
            hints.body_start_path.as_deref(),
            Some(Path::new("OEBPS/text/ch 1.xhtml"))
        );
    }

    #[test]
    fn zip_path_normalization_and_external_href_filtering() {
        let base = Path::new("OEBPS/text");
        assert_eq!(
            normalize_zip_rel_path(base, "../image/fig%201.png#top?v=2", true).as_deref(),
            Some("OEBPS/image/fig 1.png")
        );
        assert_eq!(
            normalize_zip_rel_path(base, "..\\image\\.\\fig.png", true).as_deref(),
            Some("OEBPS/image/fig.png")
        );
        assert_eq!(
            normalize_zip_rel_path(base, "../../../../escape.png", true).as_deref(),
            Some("escape.png")
        );
        assert_eq!(
            normalize_zip_rel_path(base, "/root/img.jpg", true).as_deref(),
            Some("root/img.jpg")
        );
        for ignored in [
            "",
            "   ",
            "#fragment-only",
            "data:image/png;base64,AAAA",
            "DATA:image/jpeg;base64,BBBB",
            "https://example.com/a.png",
            "http://example.com/a.png",
            "//cdn.example.com/a.png",
            "mailto:test@example.com",
        ] {
            assert_eq!(
                normalize_zip_rel_path(base, ignored, true),
                None,
                "expected None for href {:?}",
                ignored
            );
        }
    }

    #[test]
    fn chapter_kind_classification_and_colophon_boundaries() {
        let illus_blocks = vec![DocBlock::Illustration {
            idx: 0,
            asset: "asset_0001.jpg".into(),
            width: Some(800),
            height: Some(1200),
            layout: IllustrationLayout::FullPage,
            caption: None,
        }];
        let text_blocks = vec![DocBlock::Paragraph {
            idx: 0,
            text: "text".into(),
            quote_group: None,
        }];

        // 1. Empty placeholder dropped
        assert_eq!(classify_chapter_kind(&[], "", true, false, false), None);

        // 2. Illustration with <= 30 chars (even before body_start!) -> Illustration
        assert_eq!(
            classify_chapter_kind(&illus_blocks, "", true, true, false),
            Some(ChapterKind::Illustration)
        );
        let thirty = "あ".repeat(30);
        assert_eq!(
            classify_chapter_kind(&illus_blocks, &thirty, true, true, false),
            Some(ChapterKind::Illustration)
        );
        let thirty_one = "あ".repeat(31);
        assert_eq!(
            classify_chapter_kind(&illus_blocks, &thirty_one, true, true, false),
            Some(ChapterKind::Meta)
        );

        // 3. Pre-guide front matter -> Meta
        assert_eq!(
            classify_chapter_kind(&text_blocks, &"あ".repeat(500), true, true, false),
            Some(ChapterKind::Meta)
        );

        // 4. Tail colophon / copyright (< 800 chars) -> Meta
        assert!(is_colophon_or_copyright("発行所 東京出版社\nISBN 978-4-00-000000-0"));
        assert!(is_colophon_or_copyright("発行人 山田太郎\n発行所 東京出版社"));
        assert!(!is_colophon_or_copyright("発行所 東京出版社"));
        assert!(is_colophon_or_copyright("All Rights Reserved. ISBN 978-0-00-000000-0"));
        assert!(is_colophon_or_copyright("Copyright (c) 2025 Published by Acme"));
        assert!(!is_colophon_or_copyright("Copyright © 2025 only one hit"));

        let colophon_short = "発行所 東京出版社\nISBN 978-4-00-000000-0";
        assert_eq!(
            classify_chapter_kind(&text_blocks, colophon_short, true, false, true),
            Some(ChapterKind::Meta)
        );
        // Not tail spine -> Story
        assert_eq!(
            classify_chapter_kind(&text_blocks, colophon_short, true, false, false),
            Some(ChapterKind::Story)
        );
        // >= 800 chars -> Story
        let colophon_long = format!("{}{}", colophon_short, "あ".repeat(800));
        assert_eq!(
            classify_chapter_kind(&text_blocks, &colophon_long, true, false, true),
            Some(ChapterKind::Story)
        );

        // 5. No guide + no illustration + < 200 chars -> Meta; >= 200 -> Story
        assert_eq!(
            classify_chapter_kind(&text_blocks, &"a".repeat(199), false, false, false),
            Some(ChapterKind::Meta)
        );
        assert_eq!(
            classify_chapter_kind(&text_blocks, &"a".repeat(200), false, false, false),
            Some(ChapterKind::Story)
        );
        // With guide present, 199 chars after body_start stays Story
        assert_eq!(
            classify_chapter_kind(&text_blocks, &"a".repeat(199), true, false, false),
            Some(ChapterKind::Story)
        );
    }

    #[tokio::test]
    async fn empty_images_external_urls_and_merged_footnote_quote_groups() {
        let container_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

        let opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Edge Case Book</dc:title>
    <dc:language>en</dc:language>
    <dc:identifier id="uid">urn:uuid:44444444-4444-4444-4444-444444444444</dc:identifier>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="p1a" href="text/ch1_a.xhtml" media-type="application/xhtml+xml"/>
    <item id="p1b" href="text/ch1_b.xhtml" media-type="application/xhtml+xml"/>
    <item id="empty_img" href="images/empty.png" media-type="image/png"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="p1a"/>
    <itemref idref="p1b"/>
  </spine>
  <guide>
    <reference type="text" href="text/ch1_a.xhtml"/>
  </guide>
</package>"#;

        let ncx = r#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="urn:uuid:44444444-4444-4444-4444-444444444444"/></head>
  <docTitle><text>Edge Case Book</text></docTitle>
  <navMap>
    <navPoint id="n1" playOrder="1"><navLabel><text>Chapter 1</text></navLabel><content src="text/ch1_a.xhtml"/></navPoint>
  </navMap>
</ncx>"#;

        let ch1_a = r##"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body>
<p>First page<a href="#fn1">1</a> with empty and external images.</p>
<p><img src="../images/empty.png"/></p>
<p><img src="data:image/png;base64,iVBORw0KGgo="/></p>
<p><img src="https://example.com/remote.jpg"/></p>
<blockquote><p>First quote block.</p></blockquote>
<aside epub:type="footnote" id="fn1"><p>Footnote from page A.</p></aside>
</body></html>"##;

        let ch1_b = r##"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body>
<p>Second page<a href="#fn1">2</a> colliding footnote id.</p>
<blockquote><p>Second quote block.</p></blockquote>
<aside epub:type="footnote" id="fn1"><p>Footnote from page B.</p></aside>
</body></html>"##;

        let epub = TempEpub::build(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container_xml.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/toc.ncx", ncx.as_bytes()),
            ("OEBPS/text/ch1_a.xhtml", ch1_a.as_bytes()),
            ("OEBPS/text/ch1_b.xhtml", ch1_b.as_bytes()),
            ("OEBPS/images/empty.png", b""),
        ]);

        let res = parse_epub(&epub.path).await.expect("parse edge case epub");
        assert!(res.assets.is_empty(), "empty/data/https images must be skipped");
        assert_eq!(res.chapters.len(), 1);
        let ch = &res.chapters[0];
        ch.doc.validate_invariants().expect("valid merged chapter");
        assert_eq!(ch.doc.footnotes.len(), 2, "colliding footnote ids must both be preserved");
        assert_eq!(
            ch.doc.footnotes.get("fn1").map(String::as_str),
            Some("Footnote from page A.")
        );
        assert_eq!(
            ch.doc.footnotes.get("fn1_p1").map(String::as_str),
            Some("Footnote from page B.")
        );

        let para_texts: Vec<&str> = ch
            .doc
            .blocks
            .iter()
            .filter_map(|b| match b {
                DocBlock::Paragraph { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            para_texts
                .iter()
                .any(|t| t.contains("First page") && t.contains(r#"<sup data-fn="fn1">1</sup>"#)),
            "page A paragraph must retain <sup data-fn=\"fn1\">, got {:?}",
            para_texts
        );
        assert!(
            para_texts
                .iter()
                .any(|t| t.contains("Second page") && t.contains(r#"<sup data-fn="fn1_p1">2</sup>"#)),
            "page B paragraph must rewrite ref to <sup data-fn=\"fn1_p1\">, got {:?}",
            para_texts
        );

        let quote_groups: Vec<u32> = ch
            .doc
            .blocks
            .iter()
            .filter_map(|b| match b {
                DocBlock::Paragraph {
                    quote_group: Some(g),
                    ..
                } => Some(*g),
                _ => None,
            })
            .collect();
        assert_eq!(
            quote_groups,
            vec![1, 2],
            "quote_group must increment monotonically across merged spine pages"
        );
    }

    #[test]
    fn merge_spine_page_handles_intra_page_fn_collision_and_64_char_truncation() {
        let mut target_blocks = vec![DocBlock::Paragraph {
            idx: 0,
            text: r#"Page A<sup data-fn="fn1">1</sup>"#.into(),
            quote_group: None,
        }];
        let mut target_footnotes = BTreeMap::new();
        target_footnotes.insert("fn1".to_string(), "Target A".to_string());

        // Incoming page has BOTH `fn1` (collides with target) AND `fn1_p1` (would collide with attempt 0!)
        let mut page_footnotes = BTreeMap::new();
        page_footnotes.insert("fn1".to_string(), "Page B1".to_string());
        page_footnotes.insert("fn1_p1".to_string(), "Page B2".to_string());
        let incoming = dom_purifier::PurifiedSpinePage {
            blocks: vec![DocBlock::Paragraph {
                idx: 0,
                text: r#"Page B<sup data-fn="fn1">1</sup> and <sup data-fn="fn1_p1">2</sup>"#.into(),
                quote_group: None,
            }],
            footnotes: page_footnotes,
        };

        merge_spine_page(&mut target_blocks, &mut target_footnotes, incoming, 1);

        assert_eq!(target_footnotes.len(), 3);
        assert_eq!(target_footnotes.get("fn1").map(String::as_str), Some("Target A"));
        assert_eq!(target_footnotes.get("fn1_p1").map(String::as_str), Some("Page B2"));
        assert_eq!(target_footnotes.get("fn1_p1_1").map(String::as_str), Some("Page B1"));

        match &target_blocks[1] {
            DocBlock::Paragraph { text, .. } => {
                assert_eq!(
                    text,
                    r#"Page B<sup data-fn="fn1_p1_1">1</sup> and <sup data-fn="fn1_p1">2</sup>"#,
                    "single-pass rewrite must remap fn1 -> fn1_p1_1 without cascading fn1_p1"
                );
            }
            other => panic!("expected Paragraph, got {:?}", other),
        }

        // 64-char max-length colliding footnote ID truncation
        let long_id = "f".repeat(64);
        target_footnotes.insert(long_id.clone(), "Long A".to_string());
        let mut long_page_fn = BTreeMap::new();
        long_page_fn.insert(long_id.clone(), "Long B".to_string());
        let long_page = dom_purifier::PurifiedSpinePage {
            blocks: vec![DocBlock::Paragraph {
                idx: 0,
                text: format!(r#"Long<sup data-fn="{}">*</sup>"#, long_id),
                quote_group: None,
            }],
            footnotes: long_page_fn,
        };

        merge_spine_page(&mut target_blocks, &mut target_footnotes, long_page, 2);

        let expected_remapped = format!("{}_p2", "f".repeat(61));
        assert_eq!(expected_remapped.len(), 64);
        assert_eq!(
            target_footnotes.get(&expected_remapped).map(String::as_str),
            Some("Long B")
        );
        match &target_blocks[2] {
            DocBlock::Paragraph { text, .. } => {
                assert_eq!(
                    text,
                    &format!(r#"Long<sup data-fn="{}">*</sup>"#, expected_remapped)
                );
            }
            other => panic!("expected Paragraph, got {:?}", other),
        }

        reindex_blocks(&mut target_blocks);
        let doc = ChapterDocument::new(ChapterKind::Story, target_blocks, target_footnotes);
        doc.validate_invariants()
            .expect("merged chapter with remapped & truncated footnote ids must stay valid");
    }

    #[test]
    fn is_tail_spine_boundary_matrix() {
        // total_spine = 0
        assert!(!is_tail_spine(0, 0, 0));
        // total_spine = 1
        assert!(is_tail_spine(0, 1, 1));
        // total_spine = 3: only last spine item
        assert!(!is_tail_spine(0, 1, 3));
        assert!(!is_tail_spine(1, 2, 3));
        assert!(is_tail_spine(2, 3, 3));
        // total_spine = 4: last 2 items (indices 2, 3)
        assert!(!is_tail_spine(1, 2, 4));
        assert!(is_tail_spine(2, 3, 4));
        assert!(is_tail_spine(3, 4, 4));
        // total_spine = 5: last 2 items (indices 3, 4)
        assert!(!is_tail_spine(2, 3, 5));
        assert!(is_tail_spine(3, 4, 5));
        assert!(is_tail_spine(4, 5, 5));
        // total_spine = 6: last 3 items (indices 3, 4, 5)
        assert!(!is_tail_spine(2, 3, 6));
        assert!(is_tail_spine(3, 4, 6));
        assert!(is_tail_spine(4, 5, 6));
        assert!(is_tail_spine(5, 6, 6));
        // Saturating arithmetic safety
        assert!(is_tail_spine(usize::MAX, usize::MAX, 6));
    }

    #[tokio::test]
    async fn percent_encoded_base_dir_dedup_and_root_relative_image_fallback() {
        assert_eq!(
            normalize_zip_rel_path(Path::new("OEBPS/Text%20Files"), "fig%201.png", true),
            Some("OEBPS/Text Files/fig 1.png".to_string())
        );
        assert_eq!(
            normalize_zip_rel_path(Path::new("OEBPS/Other"), "../Text%20Files/fig%201.png", true),
            Some("OEBPS/Text Files/fig 1.png".to_string())
        );

        let container_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

        let opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Encoded Path Book</dc:title>
    <dc:language>en</dc:language>
    <dc:identifier id="uid">urn:uuid:55555555-5555-5555-5555-555555555555</dc:identifier>
  </metadata>
  <manifest>
    <item id="p1" href="Text%20Files/p1.xhtml" media-type="application/xhtml+xml"/>
    <item id="p2" href="Text%20Files/p2.xhtml" media-type="application/xhtml+xml"/>
    <item id="img1" href="Images/art%201.png" media-type="image/png"/>
  </manifest>
  <spine>
    <itemref idref="p1"/>
    <itemref idref="p2"/>
  </spine>
</package>"#;

        let p1 = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p><img class="fit" src="../Images/art%201.png"/></p></body></html>"#;
        // Uses root-relative `/Images/art%201.png`, exercising OPF-dir fallback + dedup
        let p2 = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p><img class="fit" src="/Images/art%201.png"/></p></body></html>"#;
        let art_png = make_png(700, 1000);

        let epub = TempEpub::build(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container_xml.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/Text Files/p1.xhtml", p1.as_bytes()),
            ("OEBPS/Text Files/p2.xhtml", p2.as_bytes()),
            ("OEBPS/Images/art 1.png", &art_png),
        ]);

        let res = parse_epub(&epub.path)
            .await
            .expect("parse percent-encoded base_dir epub");
        assert_eq!(
            res.assets.len(),
            1,
            "relative and OPF-root-relative refs to the same image must deduplicate to 1 asset"
        );
        assert_eq!(res.assets[0].original_zip_path, "OEBPS/Images/art 1.png");
        assert_eq!(res.assets[0].width, Some(700));
        assert_eq!(res.assets[0].height, Some(1000));
        assert_eq!(res.chapters.len(), 2);
        assert_eq!(res.chapters[0].doc.kind, ChapterKind::Illustration);
        assert_eq!(res.chapters[1].doc.kind, ChapterKind::Illustration);
        assert_zero_orphan_assets(&res);
    }

    #[tokio::test]
    async fn invalid_toc_fallback_to_spine_and_all_blank_spine_fallback() {
        let container_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

        // Subcase 1: TOC references only missing files + blank dc:title and dc:creator
        let opf_invalid_toc = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>   </dc:title>
    <dc:creator>   </dc:creator>
    <dc:language>en</dc:language>
    <dc:identifier id="uid">urn:uuid:66666666-6666-6666-6666-666666666666</dc:identifier>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="ch1"/>
  </spine>
</package>"#;

        let ncx_missing = r#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="urn:uuid:66666666-6666-6666-6666-666666666666"/></head>
  <docTitle><text>Missing</text></docTitle>
  <navMap>
    <navPoint id="p1" playOrder="1"><navLabel><text>Ghost</text></navLabel><content src="does_not_exist.xhtml"/></navPoint>
  </navMap>
</ncx>"#;

        let ch1 = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Recovered Chapter</h1><p>This chapter lives only in the spine because every navigation entry in toc.ncx points to a nonexistent file, yet it still contains plenty of narrative prose exceeding two hundred non-whitespace characters so fallback extracts it as a Story chapter cleanly.</p></body></html>"#;

        let epub_invalid_toc = TempEpub::build(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container_xml.as_bytes()),
            ("content.opf", opf_invalid_toc.as_bytes()),
            ("toc.ncx", ncx_missing.as_bytes()),
            ("ch1.xhtml", ch1.as_bytes()),
        ]);

        let res_invalid = parse_epub(&epub_invalid_toc.path)
            .await
            .expect("parse invalid-TOC fallback epub");
        assert!(
            res_invalid.title.starts_with("elab_epub_parser_test_"),
            "blank dc:title must fall back to file stem, got {:?}",
            res_invalid.title
        );
        assert_eq!(res_invalid.author, None, "blank dc:creator must become None");
        assert_eq!(res_invalid.chapters.len(), 1);
        assert_eq!(res_invalid.chapters[0].doc.kind, ChapterKind::Story);
        assert_eq!(
            res_invalid.chapters[0].title.as_deref(),
            Some("Recovered Chapter")
        );
        res_invalid.chapters[0]
            .doc
            .validate_invariants()
            .expect("recovered spine chapter invariants");

        // Subcase 2: All-blank spine produces Meta fallback chapter
        let opf_blank = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Empty Book</dc:title>
    <dc:identifier id="uid">urn:uuid:77777777-7777-7777-7777-777777777777</dc:identifier>
  </metadata>
  <manifest>
    <item id="b1" href="b1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="b1"/>
  </spine>
</package>"#;
        let blank_page = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>   </p></body></html>"#;

        let epub_blank = TempEpub::build(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container_xml.as_bytes()),
            ("content.opf", opf_blank.as_bytes()),
            ("b1.xhtml", blank_page.as_bytes()),
        ]);

        let res_blank = parse_epub(&epub_blank.path)
            .await
            .expect("parse all-blank spine epub");
        assert_eq!(res_blank.chapters.len(), 1);
        assert_eq!(res_blank.chapters[0].doc.kind, ChapterKind::Meta);
        assert_eq!(res_blank.chapters[0].title.as_deref(), Some("Unknown"));
        assert_eq!(
            res_blank.chapters[0].source_text,
            "No text content could be extracted."
        );
        res_blank.chapters[0]
            .doc
            .validate_invariants()
            .expect("all-blank fallback invariants");
    }
}
