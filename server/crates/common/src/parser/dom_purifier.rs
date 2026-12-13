//! 方言感知 HTML5 DOM 提纯器。
//!
//! 将单个 EPUB Spine 页的原始 XHTML 结合语言方言配置（`NormalizerProfile`）与图片解析回调，
//! 提纯为符合 `DocBlock` / `ChapterDocument` 不变量的 `PurifiedSpinePage`。
//!
//! 所有 DOM 遍历均采用显式堆栈迭代与线性时间缓冲策略，避免深层嵌套或畸形 XHTML
//! 在 2 MiB Tokio worker 栈上触发栈溢出或二次复杂度退化。

use std::collections::{BTreeMap, HashMap, HashSet};

use scraper::{ElementRef, Html, Node};

use crate::doc_ir::markup::{
    escape_html_attr, escape_html_text, is_safe_fn_id, sanitize_micro_markup, strip_micro_markup,
};
use crate::doc_ir::{DocBlock, IllustrationLayout, SceneBreakStyle};

const PROFILE_SCAN_CHAR_LIMIT: usize = 500;
const GAIJI_MAX_DIM: u32 = 64;
const DROPCAP_MAX_DIM: u32 = 128;
const FALLBACK_MIN_VISIBLE_CHARS: usize = 20;
const ORNAMENT_MAX_LEN: usize = 16;

const BLOCK_CONTAINER_TAGS: &[&str] = &[
    "body",
    "div",
    "p",
    "section",
    "article",
    "main",
    "aside",
    "header",
    "footer",
    "nav",
    "blockquote",
    "figure",
    "figcaption",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "pre",
    "address",
    "details",
    "summary",
    "table",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "td",
    "th",
    "caption",
    "center",
    "hgroup",
    "form",
    "fieldset",
    "legend",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NormalizerProfile {
    Ja,
    En,
    Generic,
}

impl NormalizerProfile {
    pub fn language_name(&self) -> Option<&'static str> {
        match self {
            Self::Ja => Some("Japanese"),
            Self::En => Some("English"),
            Self::Generic => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedImage {
    pub asset_name: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PurifiedSpinePage {
    pub blocks: Vec<DocBlock>,
    pub footnotes: BTreeMap<String, String>,
}

/// 根据 OPF `dc:language` 与样本文本字符分布探测归一化方言配置。
pub fn detect_profile(dc_language: Option<&str>, sample_texts: &[&str]) -> NormalizerProfile {
    if let Some(prefix) = dc_language.and_then(|raw| raw.trim().get(..2)) {
        if prefix.eq_ignore_ascii_case("ja") {
            return NormalizerProfile::Ja;
        }
        if prefix.eq_ignore_ascii_case("en") {
            return NormalizerProfile::En;
        }
    }

    let mut total = 0usize;
    let mut kana = 0usize;
    let mut ascii_alpha = 0usize;

    'outer: for sample in sample_texts {
        for ch in sample.chars() {
            if ch.is_whitespace() {
                continue;
            }
            total += 1;
            if is_kana(ch) {
                kana += 1;
            } else if ch.is_ascii_alphabetic() {
                ascii_alpha += 1;
            }
            if total >= PROFILE_SCAN_CHAR_LIMIT {
                break 'outer;
            }
        }
    }

    if total == 0 {
        return NormalizerProfile::Generic;
    }
    if kana * 100 >= total * 5 {
        NormalizerProfile::Ja
    } else if ascii_alpha * 100 >= total * 60 {
        NormalizerProfile::En
    } else {
        NormalizerProfile::Generic
    }
}

/// 将单页 EPUB Spine XHTML 提纯为块列表与脚注映射。
///
/// `next_quote_group` 持有下一个待分配的 1-based 引用组编号（调用方通常初始化为 `1`），
/// 且仅当 `<blockquote>` 实际产出段落时按 post-increment 延迟分配并递增。
pub fn purify_xhtml<F>(
    xhtml: &str,
    profile: NormalizerProfile,
    next_quote_group: &mut u32,
    resolve_image: &mut F,
) -> PurifiedSpinePage
where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    let doc = Html::parse_document(xhtml);
    let body = find_body(&doc);
    let mut resolver = ImageResolver::new(resolve_image);

    let (mut footnotes, hidden_fn_ids) = prescan_footnotes(body, profile, &mut resolver);

    let mut blocks = walk_blocks(body, profile, &footnotes, next_quote_group, &mut resolver);

    // 畸形 XHTML 兜底：若块提取为空但可见非空白字符 > 20，则按行拆分为转义段落
    if blocks.is_empty() {
        let visible = collect_visible_text(body);
        let visible_non_ws = visible.chars().filter(|c| !c.is_whitespace()).count();
        if visible_non_ws > FALLBACK_MIN_VISIBLE_CHARS {
            tracing::warn!(
                visible_chars = visible_non_ws,
                "dom_purifier produced empty blocks despite visible text; falling back to line-split paragraphs"
            );
            for line in visible.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let escaped = sanitize_micro_markup(&escape_html_text(trimmed));
                if !strip_micro_markup(&escaped).trim().is_empty() {
                    blocks.push(DocBlock::Paragraph {
                        idx: 0,
                        text: escaped,
                        quote_group: None,
                    });
                }
            }
        }
    }

    // 剔除未在正文可见块中被任何 `<sup data-fn="...">` 引用的 `display:none` 脚注
    if !hidden_fn_ids.is_empty() {
        let referenced = collect_referenced_fn_ids(&blocks);
        for hidden_id in &hidden_fn_ids {
            if !referenced.contains(hidden_id.as_str()) {
                footnotes.remove(hidden_id);
            }
        }
    }

    // 整页纯插图升级：若整页无 Heading 或 Paragraph，则将本页所有 Illustration 升级为 FullPage
    let has_text_blocks = blocks
        .iter()
        .any(|b| matches!(b, DocBlock::Heading { .. } | DocBlock::Paragraph { .. }));
    if !has_text_blocks {
        for block in &mut blocks {
            if let DocBlock::Illustration { layout, .. } = block {
                *layout = IllustrationLayout::FullPage;
            }
        }
    }

    // 单调递增重排 idx = 0..len
    for (i, block) in blocks.iter_mut().enumerate() {
        let idx = u32::try_from(i).unwrap_or(u32::MAX);
        match block {
            DocBlock::Heading { idx: b_idx, .. }
            | DocBlock::Paragraph { idx: b_idx, .. }
            | DocBlock::SceneBreak { idx: b_idx, .. }
            | DocBlock::Illustration { idx: b_idx, .. } => *b_idx = idx,
        }
    }

    PurifiedSpinePage { blocks, footnotes }
}

// ---------------------------------------------------------------------------
// 单页图片解析记忆化包装
// ---------------------------------------------------------------------------

struct ImageResolver<'a, F> {
    inner: &'a mut F,
    cache: HashMap<String, Option<ResolvedImage>>,
}

impl<'a, F> ImageResolver<'a, F>
where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    fn new(inner: &'a mut F) -> Self {
        Self {
            inner,
            cache: HashMap::new(),
        }
    }

    fn resolve(&mut self, src: &str) -> Option<ResolvedImage> {
        if let Some(cached) = self.cache.get(src) {
            return cached.clone();
        }
        let resolved = (self.inner)(src);
        self.cache.insert(src.to_string(), resolved.clone());
        resolved
    }
}

// ---------------------------------------------------------------------------
// 字符分类与文本辅助
// ---------------------------------------------------------------------------

fn is_kana(ch: char) -> bool {
    matches!(ch, '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}')
}

fn is_hiragana_or_prolonged(ch: char) -> bool {
    matches!(ch, '\u{3040}'..='\u{309F}' | 'ー')
}

fn is_cjk_ideograph(ch: char) -> bool {
    matches!(
        ch,
        '\u{4E00}'..='\u{9FFF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{2FA1F}'
            | '々'
    )
}

fn is_sesame_char(ch: char) -> bool {
    matches!(ch, '・' | '﹅' | '﹆' | '◦' | '•' | '●' | '丶')
}

fn is_ornament_char(ch: char) -> bool {
    matches!(
        ch,
        '*' | '＊'
            | '◇'
            | '◆'
            | '•'
            | '—'
            | '―'
            | '~'
            | '～'
            | '·'
            | '✦'
            | '✧'
            | '○'
            | '●'
            | '▪'
    )
}

fn is_ornament_text(plain: &str) -> bool {
    let mut count = 0usize;
    for ch in plain.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if !is_ornament_char(ch) {
            return false;
        }
        count += 1;
        if count > ORNAMENT_MAX_LEN {
            return false;
        }
    }
    count >= 1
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

fn push_collapsed_text(
    out: &mut String,
    raw: &str,
    trim_leading_ascii_ws: bool,
    escape_html: bool,
) {
    let mut prev_space = trim_leading_ascii_ws || out.ends_with(' ');
    for ch in raw.chars() {
        if ch.is_ascii_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            prev_space = false;
            if escape_html {
                match ch {
                    '&' => out.push_str("&amp;"),
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    _ => out.push(ch),
                }
            } else {
                out.push(ch);
            }
        }
    }
}

/// 裁剪首尾 Unicode 空白（含日语全角空格 `U+3000`）并通过 `sanitize_micro_markup` 清洗。
fn finalize_inline_markup(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let sanitized = sanitize_micro_markup(trimmed);
    let final_str = sanitized.trim();
    if strip_micro_markup(final_str).trim().is_empty() {
        return None;
    }
    Some(final_str.to_string())
}

// ---------------------------------------------------------------------------
// DOM 属性与标签判定
// ---------------------------------------------------------------------------

fn find_body(doc: &Html) -> ElementRef<'_> {
    let root = doc.root_element();
    let mut stack = vec![root.children()];
    while let Some(children) = stack.last_mut() {
        if let Some(child) = children.next() {
            if let Some(el_ref) = ElementRef::wrap(child) {
                let tag = el_ref.value().name();
                if tag.eq_ignore_ascii_case("body") {
                    return el_ref;
                }
                if !is_always_ignored_tag(tag) {
                    stack.push(el_ref.children());
                }
            }
        } else {
            stack.pop();
        }
    }
    root
}

fn is_always_ignored_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("head")
        || tag.eq_ignore_ascii_case("script")
        || tag.eq_ignore_ascii_case("style")
        || tag.eq_ignore_ascii_case("noscript")
        || tag.eq_ignore_ascii_case("meta")
        || tag.eq_ignore_ascii_case("link")
        || tag.eq_ignore_ascii_case("title")
}

fn has_display_none(style: &str) -> bool {
    style.split(';').any(|decl| {
        let Some((prop, val)) = decl.split_once(':') else {
            return false;
        };
        if !prop.trim().eq_ignore_ascii_case("display") {
            return false;
        }
        val.split('!')
            .next()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"))
    })
}

fn has_class_token_ignore_case(el: ElementRef<'_>, target: &str) -> bool {
    el.value()
        .attr("class")
        .is_some_and(|cls| cls.split_whitespace().any(|tok| tok.eq_ignore_ascii_case(target)))
}

fn class_contains_any_ignore_case(el: ElementRef<'_>, patterns: &[&str]) -> bool {
    let Some(cls) = el.value().attr("class") else {
        return false;
    };
    patterns
        .iter()
        .any(|pat| contains_ascii_ignore_case(cls, pat))
}

fn attr_epub_or_type_contains_any(el: ElementRef<'_>, patterns: &[&str]) -> bool {
    el.value().attrs().any(|(name, val)| {
        let is_type_attr = name.eq_ignore_ascii_case("epub:type")
            || name.eq_ignore_ascii_case("type")
            || name
                .rsplit_once(':')
                .is_some_and(|(_, local)| local.eq_ignore_ascii_case("type"));
        is_type_attr
            && patterns
                .iter()
                .any(|pat| contains_ascii_ignore_case(val, pat))
    })
}

fn is_ignored_nav(el: ElementRef<'_>) -> bool {
    el.value().name().eq_ignore_ascii_case("nav")
        && attr_epub_or_type_contains_any(el, &["toc", "landmarks", "page-list"])
}

fn is_footnote_element(el: ElementRef<'_>) -> bool {
    (el.value().name().eq_ignore_ascii_case("aside")
        && attr_epub_or_type_contains_any(el, &["footnote", "note"]))
        || has_class_token_ignore_case(el, "footnote")
        || has_class_token_ignore_case(el, "endnote")
}

fn is_ignored_element(el: ElementRef<'_>) -> bool {
    let tag = el.value().name();
    is_always_ignored_tag(tag)
        || is_ignored_nav(el)
        || el.value().attr("style").is_some_and(has_display_none)
        || is_footnote_element(el)
}

fn is_sesame_span(el: ElementRef<'_>) -> bool {
    el.value().name().eq_ignore_ascii_case("span")
        && class_contains_any_ignore_case(el, &["sesame", "bouten", "em-dot"])
}

fn heading_level(tag: &str) -> Option<u8> {
    if tag.eq_ignore_ascii_case("h1") {
        Some(1)
    } else if tag.eq_ignore_ascii_case("h2") {
        Some(2)
    } else if tag.eq_ignore_ascii_case("h3") {
        Some(3)
    } else if tag.eq_ignore_ascii_case("h4") {
        Some(4)
    } else if tag.eq_ignore_ascii_case("h5") {
        Some(5)
    } else if tag.eq_ignore_ascii_case("h6") {
        Some(6)
    } else {
        None
    }
}

fn is_block_container_tag(tag: &str) -> bool {
    BLOCK_CONTAINER_TAGS
        .iter()
        .any(|t| tag.eq_ignore_ascii_case(t))
}

fn is_transparent_inline_ancestor(el: ElementRef<'_>) -> bool {
    let tag = el.value().name();
    !is_block_container_tag(tag)
        && heading_level(tag).is_none()
        && !tag.eq_ignore_ascii_case("svg")
        && !tag.eq_ignore_ascii_case("html")
}

fn img_or_inline_wrapper_class_contains_any(el: ElementRef<'_>, patterns: &[&str]) -> bool {
    if class_contains_any_ignore_case(el, patterns) {
        return true;
    }
    let mut cur = el.parent().and_then(ElementRef::wrap);
    for _ in 0..2 {
        let Some(parent) = cur else {
            break;
        };
        if !is_transparent_inline_ancestor(parent) {
            break;
        }
        if class_contains_any_ignore_case(parent, patterns) {
            return true;
        }
        cur = parent.parent().and_then(ElementRef::wrap);
    }
    false
}

fn element_has_fullpage_class(el: ElementRef<'_>) -> bool {
    let Some(cls) = el.value().attr("class") else {
        return false;
    };
    if [
        "svg",
        "fullpage",
        "full-page",
        "illustration",
        "kuchie",
        "cover",
    ]
    .iter()
    .any(|hint| contains_ascii_ignore_case(cls, hint))
    {
        return true;
    }
    cls.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok.eq_ignore_ascii_case("fit"))
}

fn has_fullpage_hint(el: ElementRef<'_>) -> bool {
    let mut cur = Some(el);
    for _ in 0..=3 {
        let Some(node) = cur else {
            break;
        };
        if element_has_fullpage_class(node) {
            return true;
        }
        cur = node.parent().and_then(ElementRef::wrap);
    }
    false
}

fn img_src(el: ElementRef<'_>) -> Option<&str> {
    el.value()
        .attr("src")
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn single_char_alt(el: ElementRef<'_>) -> Option<&str> {
    el.value()
        .attr("alt")
        .map(str::trim)
        .filter(|s| s.chars().count() == 1)
}

fn extract_href_fragment(href: &str) -> Option<&str> {
    let (_, frag) = href.split_once('#')?;
    let frag = frag.trim();
    if frag.is_empty() { None } else { Some(frag) }
}

fn extract_noteref_id<'a>(
    el: ElementRef<'a>,
    footnotes: &BTreeMap<String, String>,
) -> Option<&'a str> {
    let href = el.value().attr("href")?;
    let frag = extract_href_fragment(href)?;
    footnotes.contains_key(frag).then_some(frag)
}

fn extract_svg_image_href(svg: ElementRef<'_>) -> Option<String> {
    let mut stack = vec![svg.children()];
    while let Some(children) = stack.last_mut() {
        if let Some(child) = children.next() {
            let Some(el_ref) = ElementRef::wrap(child) else {
                continue;
            };
            if el_ref.value().name().eq_ignore_ascii_case("image") {
                let href = el_ref
                    .value()
                    .attr("href")
                    .or_else(|| el_ref.value().attr("xlink:href"))
                    .or_else(|| {
                        el_ref
                            .value()
                            .attrs()
                            .find(|(k, _)| {
                                k.eq_ignore_ascii_case("href")
                                    || k.rsplit_once(':')
                                        .is_some_and(|(_, local)| local.eq_ignore_ascii_case("href"))
                            })
                            .map(|(_, v)| v)
                    })
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(h) = href {
                    return Some(h.to_string());
                }
            }
            stack.push(el_ref.children());
        } else {
            stack.pop();
        }
    }
    None
}

fn is_gaiji_dims(resolved: Option<&ResolvedImage>) -> bool {
    resolved.is_some_and(|img| {
        matches!(
            (img.width, img.height),
            (Some(w), Some(h)) if w > 0 && h > 0 && w <= GAIJI_MAX_DIM && h <= GAIJI_MAX_DIM
        )
    })
}

fn is_dropcap_dims(resolved: Option<&ResolvedImage>) -> bool {
    resolved.is_some_and(|img| {
        matches!(
            (img.width, img.height),
            (Some(w), Some(h)) if w > 0 && h > 0 && w <= DROPCAP_MAX_DIM && h <= DROPCAP_MAX_DIM
        )
    })
}

enum GaijiReplacement<'a> {
    Alt(&'a str),
    MissingJaPlaceholder,
}

fn gaiji_replacement_plan(
    el: ElementRef<'_>,
    profile: NormalizerProfile,
    has_gaiji_class: bool,
) -> Option<GaijiReplacement<'_>> {
    let alt = el
        .value()
        .attr("alt")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match profile {
        NormalizerProfile::Ja => Some(match alt {
            Some(a) => GaijiReplacement::Alt(a),
            None => GaijiReplacement::MissingJaPlaceholder,
        }),
        NormalizerProfile::En | NormalizerProfile::Generic => {
            if has_gaiji_class {
                alt.map(GaijiReplacement::Alt)
            } else {
                None
            }
        }
    }
}

fn resolve_gaiji_replacement<'a>(el: ElementRef<'a>, plan: GaijiReplacement<'a>) -> &'a str {
    match plan {
        GaijiReplacement::Alt(a) => a,
        GaijiReplacement::MissingJaPlaceholder => {
            tracing::debug!(
                src = el.value().attr("src").unwrap_or(""),
                "replacing Ja gaiji image without alt with U+25A1"
            );
            "□"
        }
    }
}

fn has_adjacent_inline_text(el: ElementRef<'_>) -> bool {
    let mut cur = el;
    loop {
        let mut hit_boundary = false;
        for sib in cur.next_siblings() {
            match sib.value() {
                Node::Text(t) => {
                    if !t.trim().is_empty() {
                        return true;
                    }
                }
                Node::Element(_) => {
                    let Some(sib_el) = ElementRef::wrap(sib) else {
                        continue;
                    };
                    if is_ignored_element(sib_el) {
                        continue;
                    }
                    let tag = sib_el.value().name();
                    if is_block_container_tag(tag)
                        || heading_level(tag).is_some()
                        || tag.eq_ignore_ascii_case("br")
                        || tag.eq_ignore_ascii_case("hr")
                        || tag.eq_ignore_ascii_case("svg")
                    {
                        hit_boundary = true;
                        break;
                    }
                    if tag.eq_ignore_ascii_case("img") {
                        continue;
                    }
                    if element_has_visible_text(sib_el) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        if hit_boundary {
            return false;
        }
        let Some(parent) = cur.parent().and_then(ElementRef::wrap) else {
            return false;
        };
        if !is_transparent_inline_ancestor(parent) {
            return false;
        }
        cur = parent;
    }
}

fn make_illustration_block(
    resolved: ResolvedImage,
    layout: IllustrationLayout,
    caption: Option<String>,
) -> Option<DocBlock> {
    let asset = resolved.asset_name.trim();
    if asset.is_empty() {
        return None;
    }
    Some(DocBlock::Illustration {
        idx: 0,
        asset: asset.to_string(),
        width: resolved.width.filter(|&w| w > 0),
        height: resolved.height.filter(|&h| h > 0),
        layout,
        caption,
    })
}

fn element_has_visible_text(root: ElementRef<'_>) -> bool {
    let mut stack = vec![root.children()];
    while let Some(children) = stack.last_mut() {
        if let Some(child) = children.next() {
            match child.value() {
                Node::Text(t) => {
                    if !t.trim().is_empty() {
                        return true;
                    }
                }
                Node::Element(_) => {
                    if let Some(el_ref) = ElementRef::wrap(child) {
                        let tag = el_ref.value().name();
                        if !is_ignored_element(el_ref)
                            && !tag.eq_ignore_ascii_case("rt")
                            && !tag.eq_ignore_ascii_case("rp")
                        {
                            stack.push(el_ref.children());
                        }
                    }
                }
                _ => {}
            }
        } else {
            stack.pop();
        }
    }
    false
}

fn collect_visible_text(root: ElementRef<'_>) -> String {
    let mut out = String::new();
    let mut stack = vec![root.children()];
    while let Some(children) = stack.last_mut() {
        if let Some(child) = children.next() {
            match child.value() {
                Node::Text(t) => out.push_str(t),
                Node::Element(_) => {
                    if let Some(el_ref) = ElementRef::wrap(child) {
                        let tag = el_ref.value().name();
                        if !is_ignored_element(el_ref)
                            && !tag.eq_ignore_ascii_case("rt")
                            && !tag.eq_ignore_ascii_case("rp")
                        {
                            stack.push(el_ref.children());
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

fn collect_referenced_fn_ids(blocks: &[DocBlock]) -> HashSet<&str> {
    const PREFIX: &str = "<sup data-fn=\"";
    let mut refs = HashSet::new();
    for block in blocks {
        let text = match block {
            DocBlock::Heading { text, .. } | DocBlock::Paragraph { text, .. } => text.as_str(),
            DocBlock::Illustration {
                caption: Some(cap), ..
            } => cap.as_str(),
            _ => continue,
        };
        let mut rest = text;
        while let Some(pos) = rest.find(PREFIX) {
            let after = &rest[pos + PREFIX.len()..];
            if let Some(end) = after.find('"') {
                refs.insert(&after[..end]);
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
    }
    refs
}

// ---------------------------------------------------------------------------
// Ruby 三分类路由
// ---------------------------------------------------------------------------

fn format_ruby(base_markup: &str, rt_raw: &str, profile: NormalizerProfile) -> String {
    let rt_trimmed = rt_raw.trim();
    let base_plain = strip_micro_markup(base_markup);
    let base_has_text = !base_plain.trim().is_empty();

    if rt_trimmed.is_empty() {
        return if base_has_text {
            base_markup.to_string()
        } else {
            String::new()
        };
    }

    // 1. 傍点 / 圏点 -> <em>{base}</em>（全方言适用）
    let rt_all_sesame = rt_trimmed
        .chars()
        .filter(|c| !c.is_whitespace())
        .all(is_sesame_char);
    if rt_all_sesame {
        return if base_has_text {
            format!("<em>{}</em>", base_markup)
        } else {
            String::new()
        };
    }

    if !base_has_text {
        return escape_html_text(rt_trimmed);
    }

    // 2. 日语方言：汉字基字 + 纯平假名/長音注音 -> 剥离 <rt>/<rp> 仅留基字
    if profile == NormalizerProfile::Ja {
        let base_has_cjk = base_plain.chars().any(is_cjk_ideograph);
        let rt_all_hiragana = rt_trimmed
            .chars()
            .filter(|c| !c.is_whitespace())
            .all(is_hiragana_or_prolonged);
        if base_has_cjk && rt_all_hiragana {
            return base_markup.to_string();
        }
    }

    // 3. 保留规范化 <ruby>{base}<rt>{rt}</rt></ruby>（去除 <rp>）
    format!(
        "<ruby>{}<rt>{}</rt></ruby>",
        base_markup,
        escape_html_text(rt_trimmed)
    )
}

// ---------------------------------------------------------------------------
// 单缓冲 O(N) 迭代行内微标记收集器
// ---------------------------------------------------------------------------

struct RubyCapture {
    base_start_len: usize,
    outer_has_text: bool,
    rt_buf: String,
}

enum InlineClose<'a> {
    None,
    BlockBoundary,
    WrapTag {
        start_len: usize,
        open_len: usize,
        close: &'static str,
        outer_has_text: bool,
    },
    ExitRt,
    FinishRuby,
    FinishNoteref {
        fn_id: &'a str,
        start_len: usize,
    },
}

fn collect_inline<'a, F>(
    root: ElementRef<'a>,
    include_root: bool,
    profile: NormalizerProfile,
    footnotes: &BTreeMap<String, String>,
    resolve_noterefs: bool,
    block_space_separator: bool,
    resolver: &mut ImageResolver<'_, F>,
) -> (String, bool)
where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    let mut out = String::new();
    let mut has_text = false;
    let mut ruby_state: Option<RubyCapture> = None;
    let mut in_rt = false;

    let mut initial_el = include_root.then_some(root);
    let mut stack = Vec::new();
    if !include_root {
        stack.push((root.children(), InlineClose::None));
    }

    loop {
        let next_el = if let Some(el_ref) = initial_el.take() {
            Some(el_ref)
        } else if let Some((children, _)) = stack.last_mut() {
            if let Some(child) = children.next() {
                match child.value() {
                    Node::Text(t) => {
                        if in_rt {
                            if let Some(ruby) = ruby_state.as_mut() {
                                push_collapsed_text(&mut ruby.rt_buf, t, false, false);
                            }
                        } else {
                            push_collapsed_text(&mut out, t, false, true);
                            if !t.trim().is_empty() {
                                has_text = true;
                            }
                        }
                        continue;
                    }
                    Node::Element(_) => ElementRef::wrap(child),
                    _ => continue,
                }
            } else {
                if let Some((_, close_action)) = stack.pop() {
                    match close_action {
                        InlineClose::None => {}
                        InlineClose::BlockBoundary => {
                            if has_text && !out.ends_with(' ') {
                                out.push(' ');
                            }
                        }
                        InlineClose::WrapTag {
                            start_len,
                            open_len,
                            close,
                            outer_has_text,
                        } => {
                            if has_text {
                                out.push_str(close);
                                has_text = true;
                            } else {
                                let had_any_chars = out.len() > open_len;
                                out.truncate(start_len);
                                if had_any_chars && !out.ends_with(' ') {
                                    out.push(' ');
                                }
                                has_text = outer_has_text;
                            }
                        }
                        InlineClose::ExitRt => {
                            in_rt = false;
                        }
                        InlineClose::FinishRuby => {
                            if let Some(ruby) = ruby_state.take() {
                                let formatted = {
                                    let base_markup = &out[ruby.base_start_len..];
                                    format_ruby(base_markup, &ruby.rt_buf, profile)
                                };
                                out.truncate(ruby.base_start_len);
                                if !formatted.is_empty() {
                                    out.push_str(&formatted);
                                    has_text = true;
                                } else {
                                    has_text = ruby.outer_has_text;
                                }
                            }
                        }
                        InlineClose::FinishNoteref { fn_id, start_len } => {
                            let inner = out.split_off(start_len);
                            let display = if has_text { inner.trim() } else { "[*]" };
                            out.push_str("<sup data-fn=\"");
                            out.push_str(&escape_html_attr(fn_id));
                            out.push_str("\">");
                            out.push_str(display);
                            out.push_str("</sup>");
                            has_text = true;
                        }
                    }
                }
                continue;
            }
        } else {
            break;
        };

        let Some(el_ref) = next_el else {
            continue;
        };

        let tag = el_ref.value().name();
        if is_always_ignored_tag(tag)
            || tag.eq_ignore_ascii_case("rp")
            || is_ignored_nav(el_ref)
            || el_ref.value().attr("style").is_some_and(has_display_none)
            || (resolve_noterefs && is_footnote_element(el_ref))
        {
            continue;
        }

        if in_rt {
            if tag.eq_ignore_ascii_case("br") {
                if let Some(ruby) = ruby_state.as_mut()
                    && !ruby.rt_buf.is_empty()
                    && !ruby.rt_buf.ends_with(' ')
                {
                    ruby.rt_buf.push(' ');
                }
            } else {
                stack.push((el_ref.children(), InlineClose::None));
            }
            continue;
        }

        if tag.eq_ignore_ascii_case("br") {
            if has_text && !out.ends_with(' ') {
                out.push(' ');
            }
        } else if tag.eq_ignore_ascii_case("rt") {
            if ruby_state.is_some() {
                in_rt = true;
                stack.push((el_ref.children(), InlineClose::ExitRt));
            }
        } else if tag.eq_ignore_ascii_case("ruby") {
            if ruby_state.is_some() {
                stack.push((el_ref.children(), InlineClose::None));
            } else {
                ruby_state = Some(RubyCapture {
                    base_start_len: out.len(),
                    outer_has_text: has_text,
                    rt_buf: String::new(),
                });
                has_text = false;
                stack.push((el_ref.children(), InlineClose::FinishRuby));
            }
        } else if tag.eq_ignore_ascii_case("em")
            || tag.eq_ignore_ascii_case("i")
            || is_sesame_span(el_ref)
        {
            let start_len = out.len();
            out.push_str("<em>");
            let open_len = out.len();
            let outer_has_text = has_text;
            has_text = false;
            stack.push((
                el_ref.children(),
                InlineClose::WrapTag {
                    start_len,
                    open_len,
                    close: "</em>",
                    outer_has_text,
                },
            ));
        } else if tag.eq_ignore_ascii_case("strong") || tag.eq_ignore_ascii_case("b") {
            let start_len = out.len();
            out.push_str("<strong>");
            let open_len = out.len();
            let outer_has_text = has_text;
            has_text = false;
            stack.push((
                el_ref.children(),
                InlineClose::WrapTag {
                    start_len,
                    open_len,
                    close: "</strong>",
                    outer_has_text,
                },
            ));
        } else if tag.eq_ignore_ascii_case("a") && resolve_noterefs {
            if let Some(fn_id) = extract_noteref_id(el_ref, footnotes) {
                let start_len = out.len();
                has_text = false;
                stack.push((
                    el_ref.children(),
                    InlineClose::FinishNoteref { fn_id, start_len },
                ));
            } else {
                stack.push((el_ref.children(), InlineClose::None));
            }
        } else if tag.eq_ignore_ascii_case("img") {
            let has_gaiji_class = img_or_inline_wrapper_class_contains_any(el_ref, &["gaiji"]);
            let is_gaiji = if has_gaiji_class {
                true
            } else if profile == NormalizerProfile::Ja {
                let resolved = img_src(el_ref).and_then(|s| resolver.resolve(s));
                is_gaiji_dims(resolved.as_ref())
            } else {
                // En/Generic 在行内语境中非 gaiji 图片不产出插图，短路跳过 resolve_image
                false
            };
            if is_gaiji
                && let Some(plan) = gaiji_replacement_plan(el_ref, profile, has_gaiji_class)
            {
                let replacement = resolve_gaiji_replacement(el_ref, plan);
                push_collapsed_text(&mut out, replacement, false, true);
                if !replacement.trim().is_empty() {
                    has_text = true;
                }
            }
        } else if tag.eq_ignore_ascii_case("svg") {
            // 行内语境中的 SVG 不展开文本
        } else if block_space_separator && is_block_container_tag(tag) {
            if has_text && !out.ends_with(' ') {
                out.push(' ');
            }
            stack.push((el_ref.children(), InlineClose::BlockBoundary));
        } else {
            stack.push((el_ref.children(), InlineClose::None));
        }
    }

    (out, has_text)
}

// ---------------------------------------------------------------------------
// 脚注预扫描（跟踪 display:none 来源并优先保留可见脚注）
// ---------------------------------------------------------------------------

fn prescan_footnotes<F>(
    root: ElementRef<'_>,
    profile: NormalizerProfile,
    resolver: &mut ImageResolver<'_, F>,
) -> (BTreeMap<String, String>, HashSet<String>)
where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    let mut footnotes = BTreeMap::new();
    let mut hidden_fn_ids = HashSet::new();
    let empty_footnotes = BTreeMap::new();
    let mut hidden_depth = 0usize;
    let mut stack = vec![(root.children(), false)];

    while let Some((children, _)) = stack.last_mut() {
        if let Some(child) = children.next() {
            let Some(el_ref) = ElementRef::wrap(child) else {
                continue;
            };
            let tag = el_ref.value().name();
            if is_always_ignored_tag(tag) || is_ignored_nav(el_ref) {
                continue;
            }
            let el_is_hidden = el_ref.value().attr("style").is_some_and(has_display_none);
            if is_footnote_element(el_ref) {
                if let Some(id) = el_ref.value().attr("id").filter(|id| is_safe_fn_id(id)) {
                    let (raw, _) = collect_inline(
                        el_ref,
                        false,
                        profile,
                        &empty_footnotes,
                        false,
                        true,
                        resolver,
                    );
                    if let Some(cleaned) = finalize_inline_markup(&raw) {
                        let is_hidden = hidden_depth > 0 || el_is_hidden;
                        if !footnotes.contains_key(id) {
                            footnotes.insert(id.to_string(), cleaned);
                            if is_hidden {
                                hidden_fn_ids.insert(id.to_string());
                            }
                        } else if !is_hidden && hidden_fn_ids.remove(id) {
                            // 同 ID 同时存在隐藏与可见脚注时，优先采用可见版本
                            footnotes.insert(id.to_string(), cleaned);
                        }
                    }
                }
                continue;
            }
            if el_is_hidden {
                hidden_depth += 1;
            }
            stack.push((el_ref.children(), el_is_hidden));
        } else if let Some((_, exited_hidden)) = stack.pop()
            && exited_hidden
        {
            hidden_depth = hidden_depth.saturating_sub(1);
        }
    }

    (footnotes, hidden_fn_ids)
}

// ---------------------------------------------------------------------------
// <figure> 与标题插图兜底提取
// ---------------------------------------------------------------------------

enum FigureExtract {
    NoImageTag,
    Skipped,
    Illustration(DocBlock),
}

fn extract_figure<F>(
    fig_el: ElementRef<'_>,
    profile: NormalizerProfile,
    footnotes: &BTreeMap<String, String>,
    resolver: &mut ImageResolver<'_, F>,
) -> FigureExtract
where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    let mut caption_el: Option<ElementRef<'_>> = None;
    let mut chosen_image: Option<(ElementRef<'_>, ResolvedImage, bool)> = None;
    let mut saw_any_image_tag = false;

    let mut stack = vec![fig_el.children()];
    while let Some(children) = stack.last_mut() {
        if let Some(child) = children.next() {
            let Some(el_ref) = ElementRef::wrap(child) else {
                continue;
            };
            if is_ignored_element(el_ref) {
                continue;
            }
            let tag = el_ref.value().name();
            if tag.eq_ignore_ascii_case("figure") {
                // 不深入嵌套 <figure>，避免 NoImageTag 回退产生 O(D^2) 重复扫描
                continue;
            }
            if tag.eq_ignore_ascii_case("figcaption") {
                if caption_el.is_none() {
                    caption_el = Some(el_ref);
                }
                continue;
            }
            if tag.eq_ignore_ascii_case("svg") {
                if let Some(href) = extract_svg_image_href(el_ref) {
                    saw_any_image_tag = true;
                    if chosen_image.is_none()
                        && let Some(resolved) = resolver.resolve(&href)
                        && !resolved.asset_name.trim().is_empty()
                    {
                        chosen_image = Some((el_ref, resolved, true));
                    }
                }
                continue;
            }
            if tag.eq_ignore_ascii_case("img") {
                saw_any_image_tag = true;
                if chosen_image.is_none()
                    && !img_or_inline_wrapper_class_contains_any(el_ref, &["gaiji"])
                    && let Some(src) = img_src(el_ref)
                    && let Some(resolved) = resolver.resolve(src)
                    && !is_gaiji_dims(Some(&resolved))
                    && !resolved.asset_name.trim().is_empty()
                {
                    chosen_image = Some((el_ref, resolved, false));
                }
                continue;
            }
            stack.push(el_ref.children());
        } else {
            stack.pop();
        }
    }

    let Some((img_el, resolved, is_svg)) = chosen_image else {
        return if saw_any_image_tag {
            FigureExtract::Skipped
        } else {
            FigureExtract::NoImageTag
        };
    };

    let caption = caption_el.and_then(|cap_el| {
        let (raw, _) = collect_inline(cap_el, false, profile, footnotes, true, true, resolver);
        finalize_inline_markup(&raw)
    });

    let layout = if is_svg || has_fullpage_hint(img_el) || has_fullpage_hint(fig_el) {
        IllustrationLayout::FullPage
    } else {
        IllustrationLayout::Block
    };

    match make_illustration_block(resolved, layout, caption) {
        Some(block) => FigureExtract::Illustration(block),
        None => FigureExtract::Skipped,
    }
}

fn extract_first_illustration<F>(
    root: ElementRef<'_>,
    resolver: &mut ImageResolver<'_, F>,
) -> Option<DocBlock>
where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    let mut stack = vec![root.children()];
    while let Some(children) = stack.last_mut() {
        if let Some(child) = children.next() {
            let Some(el_ref) = ElementRef::wrap(child) else {
                continue;
            };
            if is_ignored_element(el_ref) {
                continue;
            }
            let tag = el_ref.value().name();
            if tag.eq_ignore_ascii_case("svg") {
                if let Some(href) = extract_svg_image_href(el_ref)
                    && let Some(resolved) = resolver.resolve(&href)
                    && let Some(block) =
                        make_illustration_block(resolved, IllustrationLayout::FullPage, None)
                {
                    return Some(block);
                }
                continue;
            }
            if tag.eq_ignore_ascii_case("img") {
                if !img_or_inline_wrapper_class_contains_any(el_ref, &["gaiji"])
                    && let Some(src) = img_src(el_ref)
                    && let Some(img) = resolver.resolve(src)
                    && !is_gaiji_dims(Some(&img))
                {
                    let layout = if has_fullpage_hint(el_ref) {
                        IllustrationLayout::FullPage
                    } else {
                        IllustrationLayout::Block
                    };
                    if let Some(block) = make_illustration_block(img, layout, None) {
                        return Some(block);
                    }
                }
                continue;
            }
            stack.push(el_ref.children());
        } else {
            stack.pop();
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 迭代块级 DOM 遍历状态机
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct ParagraphState<'a> {
    p_el: Option<ElementRef<'a>>,
    at_p_start: bool,
    p_has_visible_text: Option<bool>,
}

enum BlockClose<'a> {
    Root,
    Block {
        prev_para: ParagraphState<'a>,
        prev_saw_content: bool,
        prev_pending_blank: bool,
        blocks_len_at_enter: usize,
        exits_blockquote: bool,
    },
    Transparent,
}

struct BlockWalker<'a, 'r, F> {
    profile: NormalizerProfile,
    footnotes: &'a BTreeMap<String, String>,
    next_quote_group: &'a mut u32,
    resolver: &'a mut ImageResolver<'r, F>,
    blocks: Vec<DocBlock>,
    inline_buf: String,
    inline_has_text: bool,
    saw_content: bool,
    br_count: usize,
    pending_blank_break: bool,
    no_trailing_inline_text_in_run: bool,
    blockquote_depth: usize,
    active_quote_group: Option<u32>,
    para: ParagraphState<'a>,
}

impl<'a, 'r, F> BlockWalker<'a, 'r, F>
where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    fn new(
        profile: NormalizerProfile,
        footnotes: &'a BTreeMap<String, String>,
        next_quote_group: &'a mut u32,
        resolver: &'a mut ImageResolver<'r, F>,
    ) -> Self {
        Self {
            profile,
            footnotes,
            next_quote_group,
            resolver,
            blocks: Vec::new(),
            inline_buf: String::new(),
            inline_has_text: false,
            saw_content: false,
            br_count: 0,
            pending_blank_break: false,
            no_trailing_inline_text_in_run: false,
            blockquote_depth: 0,
            active_quote_group: None,
            para: ParagraphState::default(),
        }
    }

    fn current_quote_group(&mut self) -> Option<u32> {
        if self.blockquote_depth == 0 {
            return None;
        }
        if let Some(id) = self.active_quote_group {
            return Some(id);
        }
        let id = (*self.next_quote_group).max(1);
        *self.next_quote_group = id.saturating_add(1);
        self.active_quote_group = Some(id);
        Some(id)
    }

    fn current_p_has_visible_text(&mut self) -> bool {
        if let Some(cached) = self.para.p_has_visible_text {
            return cached;
        }
        let has_text = self.para.p_el.is_none_or(element_has_visible_text);
        self.para.p_has_visible_text = Some(has_text);
        has_text
    }

    fn has_trailing_inline_text(&mut self, el_ref: ElementRef<'a>) -> bool {
        if self.no_trailing_inline_text_in_run {
            return false;
        }
        let has_adj = has_adjacent_inline_text(el_ref);
        if !has_adj {
            self.no_trailing_inline_text_in_run = true;
        }
        has_adj
    }

    fn flush_inline(&mut self, reset_br_state: bool) {
        if !self.inline_buf.is_empty() {
            let raw = std::mem::take(&mut self.inline_buf);
            self.inline_has_text = false;
            if let Some(cleaned) = finalize_inline_markup(&raw) {
                let plain = strip_micro_markup(&cleaned);
                if is_ornament_text(&plain) {
                    self.pending_blank_break = false;
                    self.blocks.push(DocBlock::SceneBreak {
                        idx: 0,
                        style: SceneBreakStyle::Ornament,
                    });
                } else {
                    if self.pending_blank_break {
                        self.blocks.push(DocBlock::SceneBreak {
                            idx: 0,
                            style: SceneBreakStyle::Blank,
                        });
                        self.pending_blank_break = false;
                    }
                    let quote_group = self.current_quote_group();
                    self.blocks.push(DocBlock::Paragraph {
                        idx: 0,
                        text: cleaned,
                        quote_group,
                    });
                }
                self.saw_content = true;
                self.para.at_p_start = false;
            }
        }
        if reset_br_state {
            self.saw_content = false;
            self.br_count = 0;
            self.no_trailing_inline_text_in_run = false;
        }
    }

    fn push_illustration(&mut self, block: DocBlock) {
        self.flush_inline(true);
        self.para.at_p_start = false;
        if self.pending_blank_break {
            self.blocks.push(DocBlock::SceneBreak {
                idx: 0,
                style: SceneBreakStyle::Blank,
            });
            self.pending_blank_break = false;
        }
        self.blocks.push(block);
        self.saw_content = true;
    }

    fn handle_text(&mut self, raw: &str) {
        if raw.trim().is_empty() {
            if self.inline_has_text {
                push_collapsed_text(&mut self.inline_buf, raw, false, true);
            }
            return;
        }
        self.br_count = 0;
        let trim_leading = !self.inline_has_text;
        push_collapsed_text(&mut self.inline_buf, raw, trim_leading, true);
        self.inline_has_text = true;
        self.para.at_p_start = false;
    }

    fn handle_br(&mut self) {
        if self.inline_has_text {
            self.flush_inline(false);
            self.br_count = 1;
        } else if self.saw_content {
            self.br_count = self.br_count.saturating_add(1);
            if self.br_count >= 2 {
                self.pending_blank_break = true;
            }
        }
        self.no_trailing_inline_text_in_run = false;
    }

    fn emit_gaiji_if_inline(&mut self, el_ref: ElementRef<'a>, has_gaiji_class: bool) {
        let Some(plan) = gaiji_replacement_plan(el_ref, self.profile, has_gaiji_class) else {
            return;
        };
        let is_inline_context = self.inline_has_text
            || (self.para.p_el.is_some() && has_gaiji_class)
            || self.has_trailing_inline_text(el_ref);
        if is_inline_context {
            let replacement = resolve_gaiji_replacement(el_ref, plan);
            self.br_count = 0;
            push_collapsed_text(&mut self.inline_buf, replacement, false, true);
            self.inline_has_text = true;
            self.para.at_p_start = false;
        }
    }

    fn handle_img(&mut self, el_ref: ElementRef<'a>) {
        // 1a. 英文方言段首首字下沉图片（class 命中时短路跳过 resolve_image）
        let can_be_dropcap = self.profile == NormalizerProfile::En
            && self.para.p_el.is_some()
            && self.para.at_p_start
            && !self.inline_has_text;
        let dropcap_letter = if can_be_dropcap {
            single_char_alt(el_ref)
        } else {
            None
        };
        if let Some(letter) = dropcap_letter
            && img_or_inline_wrapper_class_contains_any(el_ref, &["drop", "init"])
            && self.current_p_has_visible_text()
        {
            self.br_count = 0;
            push_collapsed_text(&mut self.inline_buf, letter, false, true);
            self.inline_has_text = true;
            self.para.at_p_start = false;
            return;
        }

        // 2a. 显式 gaiji 类短路跳过 resolve_image
        if img_or_inline_wrapper_class_contains_any(el_ref, &["gaiji"]) {
            self.emit_gaiji_if_inline(el_ref, true);
            return;
        }

        let resolved = img_src(el_ref).and_then(|s| self.resolver.resolve(s));

        // 1b. 英文方言段首首字下沉图片（按探测尺寸 <= 128x128 判定）
        if let Some(letter) = dropcap_letter
            && is_dropcap_dims(resolved.as_ref())
            && self.current_p_has_visible_text()
        {
            self.br_count = 0;
            push_collapsed_text(&mut self.inline_buf, letter, false, true);
            self.inline_has_text = true;
            self.para.at_p_start = false;
            return;
        }

        // 2b. 小尺寸外字 / 图标（<= 64x64）
        if is_gaiji_dims(resolved.as_ref()) {
            self.emit_gaiji_if_inline(el_ref, false);
            return;
        }

        // 3. 独立 / 块级插图
        if let Some(img) = resolved {
            let layout = if has_fullpage_hint(el_ref) {
                IllustrationLayout::FullPage
            } else {
                IllustrationLayout::Block
            };
            if let Some(block) = make_illustration_block(img, layout, None) {
                self.push_illustration(block);
            }
        }
    }
}

fn enter_block_container<'a, F>(
    walker: &mut BlockWalker<'a, '_, F>,
    new_para: ParagraphState<'a>,
    exits_blockquote: bool,
) -> BlockClose<'a>
where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    walker.flush_inline(false);
    if exits_blockquote {
        walker.blockquote_depth += 1;
    }
    let close = BlockClose::Block {
        prev_para: walker.para,
        prev_saw_content: walker.saw_content,
        prev_pending_blank: walker.pending_blank_break,
        blocks_len_at_enter: walker.blocks.len(),
        exits_blockquote,
    };
    walker.para = new_para;
    walker.saw_content = false;
    walker.br_count = 0;
    walker.no_trailing_inline_text_in_run = false;
    close
}

fn walk_blocks<F>(
    root: ElementRef<'_>,
    profile: NormalizerProfile,
    footnotes: &BTreeMap<String, String>,
    next_quote_group: &mut u32,
    resolver: &mut ImageResolver<'_, F>,
) -> Vec<DocBlock>
where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    let mut walker = BlockWalker::new(profile, footnotes, next_quote_group, resolver);
    let mut stack = vec![(root.children(), BlockClose::Root)];

    while let Some((children, _)) = stack.last_mut() {
        if let Some(child) = children.next() {
            match child.value() {
                Node::Text(t) => walker.handle_text(t),
                Node::Element(_) => {
                    let Some(el_ref) = ElementRef::wrap(child) else {
                        continue;
                    };
                    if is_ignored_element(el_ref) {
                        continue;
                    }
                    let tag = el_ref.value().name();

                    if tag.eq_ignore_ascii_case("br") {
                        walker.handle_br();
                    } else if tag.eq_ignore_ascii_case("hr") {
                        walker.flush_inline(true);
                        walker.pending_blank_break = false;
                        walker.para.at_p_start = false;
                        walker.blocks.push(DocBlock::SceneBreak {
                            idx: 0,
                            style: SceneBreakStyle::Ornament,
                        });
                        walker.saw_content = true;
                    } else if let Some(level) = heading_level(tag) {
                        walker.flush_inline(true);
                        walker.pending_blank_break = false;
                        walker.para.at_p_start = false;
                        let (raw, _) = collect_inline(
                            el_ref,
                            false,
                            walker.profile,
                            walker.footnotes,
                            true,
                            true,
                            walker.resolver,
                        );
                        if let Some(cleaned) = finalize_inline_markup(&raw) {
                            walker.blocks.push(DocBlock::Heading {
                                idx: 0,
                                level,
                                text: cleaned,
                            });
                            walker.saw_content = true;
                        } else if let Some(illust) =
                            extract_first_illustration(el_ref, walker.resolver)
                        {
                            walker.push_illustration(illust);
                        }
                    } else if tag.eq_ignore_ascii_case("svg") {
                        walker.no_trailing_inline_text_in_run = false;
                        if let Some(href) = extract_svg_image_href(el_ref)
                            && let Some(resolved) = walker.resolver.resolve(&href)
                            && let Some(block) = make_illustration_block(
                                resolved,
                                IllustrationLayout::FullPage,
                                None,
                            )
                        {
                            walker.push_illustration(block);
                        }
                    } else if tag.eq_ignore_ascii_case("figure") {
                        walker.flush_inline(false);
                        walker.para.at_p_start = false;
                        match extract_figure(el_ref, walker.profile, walker.footnotes, walker.resolver)
                        {
                            FigureExtract::Illustration(block) => walker.push_illustration(block),
                            FigureExtract::Skipped => {
                                walker.br_count = 0;
                                walker.no_trailing_inline_text_in_run = false;
                            }
                            FigureExtract::NoImageTag => {
                                let close = enter_block_container(
                                    &mut walker,
                                    ParagraphState::default(),
                                    false,
                                );
                                stack.push((el_ref.children(), close));
                            }
                        }
                    } else if tag.eq_ignore_ascii_case("img") {
                        walker.handle_img(el_ref);
                    } else if tag.eq_ignore_ascii_case("blockquote") {
                        let close =
                            enter_block_container(&mut walker, ParagraphState::default(), true);
                        stack.push((el_ref.children(), close));
                    } else if tag.eq_ignore_ascii_case("em")
                        || tag.eq_ignore_ascii_case("i")
                        || tag.eq_ignore_ascii_case("strong")
                        || tag.eq_ignore_ascii_case("b")
                        || is_sesame_span(el_ref)
                        || tag.eq_ignore_ascii_case("ruby")
                    {
                        let (markup, has_text) = collect_inline(
                            el_ref,
                            true,
                            walker.profile,
                            walker.footnotes,
                            true,
                            false,
                            walker.resolver,
                        );
                        if has_text {
                            walker.br_count = 0;
                            walker.inline_buf.push_str(&markup);
                            walker.inline_has_text = true;
                            walker.para.at_p_start = false;
                        } else if !markup.is_empty()
                            && walker.inline_has_text
                            && !walker.inline_buf.ends_with(' ')
                        {
                            walker.inline_buf.push(' ');
                        }
                    } else if tag.eq_ignore_ascii_case("a") {
                        if extract_noteref_id(el_ref, walker.footnotes).is_some() {
                            let (markup, has_text) = collect_inline(
                                el_ref,
                                true,
                                walker.profile,
                                walker.footnotes,
                                true,
                                false,
                                walker.resolver,
                            );
                            if has_text {
                                walker.br_count = 0;
                                walker.inline_buf.push_str(&markup);
                                walker.inline_has_text = true;
                                walker.para.at_p_start = false;
                            }
                        } else {
                            stack.push((el_ref.children(), BlockClose::Transparent));
                        }
                    } else if tag.eq_ignore_ascii_case("rp") || tag.eq_ignore_ascii_case("rt") {
                        // 孤立 <rp> / <rt> 跳过
                    } else if is_block_container_tag(tag) {
                        let new_para = if tag.eq_ignore_ascii_case("p") {
                            ParagraphState {
                                p_el: Some(el_ref),
                                at_p_start: true,
                                p_has_visible_text: None,
                            }
                        } else {
                            ParagraphState::default()
                        };
                        let close = enter_block_container(&mut walker, new_para, false);
                        stack.push((el_ref.children(), close));
                    } else {
                        stack.push((el_ref.children(), BlockClose::Transparent));
                    }
                }
                _ => {}
            }
        } else if let Some((_, close_action)) = stack.pop() {
            match close_action {
                BlockClose::Root => {
                    walker.flush_inline(true);
                }
                BlockClose::Block {
                    prev_para,
                    prev_saw_content,
                    prev_pending_blank,
                    blocks_len_at_enter,
                    exits_blockquote,
                } => {
                    walker.flush_inline(true);
                    let emitted_any = walker.blocks.len() > blocks_len_at_enter;
                    walker.para = prev_para;
                    walker.saw_content = prev_saw_content || emitted_any;
                    walker.pending_blank_break = if emitted_any {
                        false
                    } else {
                        prev_pending_blank
                    };
                    walker.br_count = 0;
                    walker.no_trailing_inline_text_in_run = false;
                    if exits_blockquote {
                        walker.blockquote_depth = walker.blockquote_depth.saturating_sub(1);
                        if walker.blockquote_depth == 0 {
                            walker.active_quote_group = None;
                        }
                    }
                }
                BlockClose::Transparent => {}
            }
        }
    }

    walker.blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_ir::{ChapterDocument, ChapterKind, IllustrationLayout, SceneBreakStyle};

    fn assert_valid_page(page: &PurifiedSpinePage) {
        let doc = ChapterDocument::new(
            ChapterKind::Story,
            page.blocks.clone(),
            page.footnotes.clone(),
        );
        doc.validate_invariants()
            .expect("purified page must satisfy ChapterDocument invariants");
    }

    fn no_images(_src: &str) -> Option<ResolvedImage> {
        None
    }

    #[test]
    fn detects_profile_from_opf_or_char_distribution() {
        assert_eq!(NormalizerProfile::Ja.language_name(), Some("Japanese"));
        assert_eq!(NormalizerProfile::En.language_name(), Some("English"));
        assert_eq!(NormalizerProfile::Generic.language_name(), None);

        // OPF dc:language takes priority (case-insensitive & trimmed)
        assert_eq!(
            detect_profile(Some("ja"), &["English text"]),
            NormalizerProfile::Ja
        );
        assert_eq!(
            detect_profile(Some("  JA-JP "), &[]),
            NormalizerProfile::Ja
        );
        assert_eq!(
            detect_profile(Some("en"), &["日本語の文章です。"]),
            NormalizerProfile::En
        );
        assert_eq!(
            detect_profile(Some("en-US"), &[]),
            NormalizerProfile::En
        );

        // Fallback to character distribution when dc:language is absent or non-ja/en
        assert_eq!(
            detect_profile(None, &["彼は静かに扉を開けた。"]),
            NormalizerProfile::Ja
        );
        assert_eq!(
            detect_profile(Some(""), &["カタカナのテスト文字列"]),
            NormalizerProfile::Ja
        );
        assert_eq!(
            detect_profile(None, &["It was a bright cold day in April."]),
            NormalizerProfile::En
        );
        assert_eq!(
            detect_profile(Some("zh-CN"), &["这是一段纯中文小说正文内容。"]),
            NormalizerProfile::Generic
        );
        assert_eq!(
            detect_profile(None, &["   \n\t  "]),
            NormalizerProfile::Generic
        );

        // Exact boundary checks: 5% kana -> Ja, 60% ASCII alpha -> En
        let exact_5_pct_ja = format!("{}{}", "汉".repeat(95), "あ".repeat(5));
        assert_eq!(
            detect_profile(None, &[&exact_5_pct_ja]),
            NormalizerProfile::Ja
        );
        let below_5_pct_ja = format!("{}{}", "汉".repeat(96), "あ".repeat(4));
        assert_eq!(
            detect_profile(None, &[&below_5_pct_ja]),
            NormalizerProfile::Generic
        );
        let exact_60_pct_en = format!("{}{}", "a".repeat(60), "1".repeat(40));
        assert_eq!(
            detect_profile(None, &[&exact_60_pct_en]),
            NormalizerProfile::En
        );

        // Cap at 500 non-whitespace chars: 520 Chinese chars followed by hiragana stays Generic
        let zh_prefix = "汉".repeat(520);
        let ja_suffix = "あ".repeat(200);
        assert_eq!(
            detect_profile(None, &[&zh_prefix, &ja_suffix]),
            NormalizerProfile::Generic
        );
    }

    #[test]
    fn ja_profile_routes_three_ruby_categories_and_strips_indent() {
        let xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
        <html xmlns="http://www.w3.org/1999/xhtml">
          <head><title>第一章</title><style>.x { color: red; }</style></head>
          <body>
            <h1>　第一章</h1>
            <p>　<ruby>漢字<rp>（</rp><rt>かんじ</rt><rp>）</rp></ruby>と<ruby>人々<rt>ひとびと</rt></ruby>と<ruby>超電磁砲<rp>(</rp><rt>レールガン</rt><rp>)</rp></ruby>と<ruby>強調<rt>・・</rt></ruby>と<span class="bouten">傍点</span>。</p>
            <p>　<ruby>本気<rt>マジ</rt></ruby>で<ruby>あれ<rt>ほんとう</rt></ruby>と<ruby>秘密<rt>﹅﹅</rt></ruby>。</p>
          </body>
        </html>"#;

        let mut qg = 1;
        let page = purify_xhtml(xhtml, NormalizerProfile::Ja, &mut qg, &mut no_images);
        assert_valid_page(&page);
        assert_eq!(page.blocks.len(), 3);
        assert_eq!(
            page.blocks[0],
            DocBlock::Heading {
                idx: 0,
                level: 1,
                text: "第一章".into(),
            }
        );
        assert_eq!(
            page.blocks[1],
            DocBlock::Paragraph {
                idx: 1,
                text: "漢字と人々と<ruby>超電磁砲<rt>レールガン</rt></ruby>と<em>強調</em>と<em>傍点</em>。"
                    .into(),
                quote_group: None,
            }
        );
        assert_eq!(
            page.blocks[2],
            DocBlock::Paragraph {
                idx: 2,
                text: "<ruby>本気<rt>マジ</rt></ruby>で<ruby>あれ<rt>ほんとう</rt></ruby>と<em>秘密</em>。"
                    .into(),
                quote_group: None,
            }
        );
    }

    #[test]
    fn ja_profile_extracts_svg_kuchie_and_inlines_gaiji() {
        let xhtml = r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:xlink="http://www.w3.org/1999/xlink">
          <body>
            <div class="main">
              <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 1600">
                <image width="1200" height="1600" xlink:href="../Images/kuchie_01.jpg" />
              </svg>
              <p>　<img class="gaiji" src="../Images/g_yoshi.png" alt="𠮷" />野さんと<img src="../Images/g_small.png" />の物語。</p>
              <p><img src="../Images/scene_01.jpg" /></p>
            </div>
          </body>
        </html>"#;

        let mut resolver = |src: &str| -> Option<ResolvedImage> {
            match src {
                "../Images/kuchie_01.jpg" => Some(ResolvedImage {
                    asset_name: "asset_0001.jpg".into(),
                    width: Some(1200),
                    height: Some(1600),
                }),
                "../Images/g_small.png" => Some(ResolvedImage {
                    asset_name: "asset_0003.png".into(),
                    width: Some(32),
                    height: Some(32),
                }),
                "../Images/scene_01.jpg" => Some(ResolvedImage {
                    asset_name: "asset_0004.jpg".into(),
                    width: Some(900),
                    height: Some(600),
                }),
                _ => None,
            }
        };

        let mut qg = 1;
        let page = purify_xhtml(xhtml, NormalizerProfile::Ja, &mut qg, &mut resolver);
        assert_valid_page(&page);
        assert_eq!(page.blocks.len(), 3);
        assert_eq!(
            page.blocks[0],
            DocBlock::Illustration {
                idx: 0,
                asset: "asset_0001.jpg".into(),
                width: Some(1200),
                height: Some(1600),
                layout: IllustrationLayout::FullPage,
                caption: None,
            }
        );
        assert_eq!(
            page.blocks[1],
            DocBlock::Paragraph {
                idx: 1,
                text: "𠮷野さんと□の物語。".into(),
                quote_group: None,
            }
        );
        assert_eq!(
            page.blocks[2],
            DocBlock::Illustration {
                idx: 2,
                asset: "asset_0004.jpg".into(),
                width: Some(900),
                height: Some(600),
                layout: IllustrationLayout::Block,
                caption: None,
            }
        );
    }

    #[test]
    fn en_profile_stitches_dropcap_and_preserves_italics() {
        let xhtml = r#"<html>
          <body>
            <p><span class="dropcap">W</span>HEN the <i>bell</i> tolled, <b>silence</b> followed.</p>
            <p><img class="dropcap" src="img/drop_t.png" alt="T" />HE night was <em>cold</em> and <strong>dark</strong>.</p>
            <p><img src="img/init_s.png" alt="S" />UDDENLY a light flashed.</p>
          </body>
        </html>"#;

        let mut resolver = |src: &str| -> Option<ResolvedImage> {
            match src {
                "img/init_s.png" => Some(ResolvedImage {
                    asset_name: "init_s.png".into(),
                    width: Some(96),
                    height: Some(96),
                }),
                _ => None,
            }
        };

        let mut qg = 1;
        let page = purify_xhtml(xhtml, NormalizerProfile::En, &mut qg, &mut resolver);
        assert_valid_page(&page);
        assert_eq!(page.blocks.len(), 3);
        assert_eq!(
            page.blocks[0],
            DocBlock::Paragraph {
                idx: 0,
                text: "WHEN the <em>bell</em> tolled, <strong>silence</strong> followed.".into(),
                quote_group: None,
            }
        );
        assert_eq!(
            page.blocks[1],
            DocBlock::Paragraph {
                idx: 1,
                text: "THE night was <em>cold</em> and <strong>dark</strong>.".into(),
                quote_group: None,
            }
        );
        assert_eq!(
            page.blocks[2],
            DocBlock::Paragraph {
                idx: 2,
                text: "SUDDENLY a light flashed.".into(),
                quote_group: None,
            }
        );
    }

    #[test]
    fn splits_wild_double_br_and_extracts_blockquote_and_footnotes() {
        let xhtml = r##"<html xmlns:epub="http://www.idpf.org/2007/ops">
          <body>
            <nav epub:type="toc"><ol><li><a href="c1.xhtml">Skip TOC</a></li></ol></nav>
            <div style="display: none">Hidden banner</div>
            <div>
              First line.<br/>
              Second line.<br/><br/>
              After blank break<a epub:type="noteref" href="#fn1">[1]</a>.
            </div>
            <hr/>
            <p>* * *</p>
            <blockquote>
              <p>Quoted paragraph one.</p>
              <blockquote><p>Nested quote keeps same group.</p></blockquote>
            </blockquote>
            <blockquote>
              <p>Second quote group<a class="footnote-ref" href="ch1.xhtml#fn2"></a>.</p>
            </blockquote>
            <aside epub:type="footnote" id="fn1"><p>Footnote <em>one</em> body.</p></aside>
            <div class="endnote" id="fn2">Second footnote text.</div>
          </body>
        </html>"##;

        let mut qg = 1;
        let page = purify_xhtml(xhtml, NormalizerProfile::En, &mut qg, &mut no_images);
        assert_valid_page(&page);
        assert_eq!(qg, 3);

        assert_eq!(
            page.footnotes.get("fn1").map(String::as_str),
            Some("Footnote <em>one</em> body.")
        );
        assert_eq!(
            page.footnotes.get("fn2").map(String::as_str),
            Some("Second footnote text.")
        );
        assert_eq!(page.footnotes.len(), 2);

        assert_eq!(
            page.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "First line.".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "Second line.".into(),
                    quote_group: None,
                },
                DocBlock::SceneBreak {
                    idx: 2,
                    style: SceneBreakStyle::Blank,
                },
                DocBlock::Paragraph {
                    idx: 3,
                    text: r#"After blank break<sup data-fn="fn1">[1]</sup>."#.into(),
                    quote_group: None,
                },
                DocBlock::SceneBreak {
                    idx: 4,
                    style: SceneBreakStyle::Ornament,
                },
                DocBlock::SceneBreak {
                    idx: 5,
                    style: SceneBreakStyle::Ornament,
                },
                DocBlock::Paragraph {
                    idx: 6,
                    text: "Quoted paragraph one.".into(),
                    quote_group: Some(1),
                },
                DocBlock::Paragraph {
                    idx: 7,
                    text: "Nested quote keeps same group.".into(),
                    quote_group: Some(1),
                },
                DocBlock::Paragraph {
                    idx: 8,
                    text: r#"Second quote group<sup data-fn="fn2">[*]</sup>."#.into(),
                    quote_group: Some(2),
                },
            ]
        );
    }

    #[test]
    fn broken_noteref_degrades_to_plain_text_and_validates_invariants() {
        let xhtml = r##"<html xmlns:epub="http://www.idpf.org/2007/ops">
          <body>
            <p>Ref to missing<sup><a epub:type="noteref" href="#missing_fn">[1]</a></sup> and unsafe<a epub:type="noteref" href="#bad id!">[2]</a> and valid<a epub:type="noteref" href="#ok_fn">[3]</a>.</p>
            <aside epub:type="footnote" id="bad id!">Should not leak into story blocks.</aside>
            <aside epub:type="footnote" id="empty_fn"></aside>
            <aside epub:type="footnote" id="ok_fn">Valid &lt;note&gt; with <script>evil()</script> safe text.</aside>
          </body>
        </html>"##;

        let mut qg = 1;
        let page = purify_xhtml(xhtml, NormalizerProfile::En, &mut qg, &mut no_images);
        assert_valid_page(&page);

        assert_eq!(page.blocks.len(), 1);
        assert_eq!(page.footnotes.len(), 1);
        assert_eq!(
            page.footnotes.get("ok_fn").map(String::as_str),
            Some("Valid &lt;note&gt; with safe text.")
        );
        assert_eq!(
            page.blocks[0],
            DocBlock::Paragraph {
                idx: 0,
                text: r#"Ref to missing[1] and unsafe[2] and valid<sup data-fn="ok_fn">[3]</sup>."#
                    .into(),
                quote_group: None,
            }
        );
        assert!(!match &page.blocks[0] {
            DocBlock::Paragraph { text, .. } => {
                text.contains("missing_fn") || text.contains("bad id")
            }
            _ => true,
        });
    }

    #[test]
    fn figure_with_caption_and_pure_illustration_page_upgrade() {
        let mut resolver = |src: &str| -> Option<ResolvedImage> {
            match src {
                "fig1.jpg" => Some(ResolvedImage {
                    asset_name: "asset_fig1.jpg".into(),
                    width: Some(800),
                    height: Some(600),
                }),
                "fig2.jpg" => Some(ResolvedImage {
                    asset_name: "asset_fig2.jpg".into(),
                    width: Some(1200),
                    height: Some(1600),
                }),
                "sole.jpg" => Some(ResolvedImage {
                    asset_name: "asset_sole.jpg".into(),
                    width: Some(1000),
                    height: Some(1400),
                }),
                _ => None,
            }
        };

        // Page with text + regular figure (Block) + fullpage-hinted figure (FullPage)
        let mixed_xhtml = r#"<html><body>
            <p>Intro paragraph.</p>
            <figure>
              <img src="fig1.jpg" />
              <figcaption>A <em>castle</em> at dusk.</figcaption>
            </figure>
            <div class="kuchie">
              <figure>
                <img src="fig2.jpg" />
                <figcaption>Color insert</figcaption>
              </figure>
            </div>
        </body></html>"#;

        let mut qg = 1;
        let mixed = purify_xhtml(mixed_xhtml, NormalizerProfile::En, &mut qg, &mut resolver);
        assert_valid_page(&mixed);
        assert_eq!(
            mixed.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "Intro paragraph.".into(),
                    quote_group: None,
                },
                DocBlock::Illustration {
                    idx: 1,
                    asset: "asset_fig1.jpg".into(),
                    width: Some(800),
                    height: Some(600),
                    layout: IllustrationLayout::Block,
                    caption: Some("A <em>castle</em> at dusk.".into()),
                },
                DocBlock::Illustration {
                    idx: 2,
                    asset: "asset_fig2.jpg".into(),
                    width: Some(1200),
                    height: Some(1600),
                    layout: IllustrationLayout::FullPage,
                    caption: Some("Color insert".into()),
                },
            ]
        );

        // Pure illustration page (no Heading or Paragraph) upgrades Block -> FullPage
        let pure_illust_xhtml = r#"<html><body>
            <figure>
              <img src="sole.jpg" />
              <figcaption>Frontispiece</figcaption>
            </figure>
        </body></html>"#;

        let pure = purify_xhtml(
            pure_illust_xhtml,
            NormalizerProfile::En,
            &mut qg,
            &mut resolver,
        );
        assert_valid_page(&pure);
        assert_eq!(
            pure.blocks,
            vec![DocBlock::Illustration {
                idx: 0,
                asset: "asset_sole.jpg".into(),
                width: Some(1000),
                height: Some(1400),
                layout: IllustrationLayout::FullPage,
                caption: Some("Frontispiece".into()),
            }]
        );
    }

    #[test]
    fn deeply_nested_xhtml_does_not_overflow_stack() {
        let handle = std::thread::Builder::new()
            .name("small-stack-dom-purifier".into())
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let mut qg = 1;
                let deep_divs = format!(
                    "<html><body>{}<p>Deep text survives safely.</p>{}</body></html>",
                    "<div>".repeat(2500),
                    "</div>".repeat(2500)
                );
                let page = purify_xhtml(&deep_divs, NormalizerProfile::En, &mut qg, &mut no_images);
                assert_valid_page(&page);
                assert_eq!(
                    page.blocks,
                    vec![DocBlock::Paragraph {
                        idx: 0,
                        text: "Deep text survives safely.".into(),
                        quote_group: None,
                    }]
                );

                let deep_spans = format!(
                    "<html><body><p>{}Nested span text{}</p></body></html>",
                    "<span>".repeat(2500),
                    "</span>".repeat(2500)
                );
                let page2 =
                    purify_xhtml(&deep_spans, NormalizerProfile::En, &mut qg, &mut no_images);
                assert_valid_page(&page2);
                assert_eq!(
                    page2.blocks,
                    vec![DocBlock::Paragraph {
                        idx: 0,
                        text: "Nested span text".into(),
                        quote_group: None,
                    }]
                );

                let deep_em = format!(
                    "<html><body><p>{}Deep em text{}</p></body></html>",
                    "<em>".repeat(2500),
                    "</em>".repeat(2500)
                );
                let page3 = purify_xhtml(&deep_em, NormalizerProfile::En, &mut qg, &mut no_images);
                assert_valid_page(&page3);
                assert_eq!(page3.blocks.len(), 1);

                // Deeply nested <figure> and consecutive spacer <img>s must remain linear time
                let mut resolver = |src: &str| -> Option<ResolvedImage> {
                    match src {
                        "leaf.jpg" => Some(ResolvedImage {
                            asset_name: "leaf.jpg".into(),
                            width: Some(800),
                            height: Some(600),
                        }),
                        "sp.gif" => Some(ResolvedImage {
                            asset_name: "sp.gif".into(),
                            width: Some(16),
                            height: Some(16),
                        }),
                        _ => None,
                    }
                };
                let deep_figures = format!(
                    "<html><body>{}<img src=\"leaf.jpg\" />{}</body></html>",
                    "<figure>".repeat(1500),
                    "</figure>".repeat(1500)
                );
                let page4 =
                    purify_xhtml(&deep_figures, NormalizerProfile::En, &mut qg, &mut resolver);
                assert_valid_page(&page4);
                assert_eq!(
                    page4.blocks,
                    vec![DocBlock::Illustration {
                        idx: 0,
                        asset: "leaf.jpg".into(),
                        width: Some(800),
                        height: Some(600),
                        layout: IllustrationLayout::FullPage,
                        caption: None,
                    }]
                );

                let many_spacers = format!(
                    "<html><body><div>{}</div></body></html>",
                    "<img src=\"sp.gif\" />".repeat(2000)
                );
                let page5 =
                    purify_xhtml(&many_spacers, NormalizerProfile::Ja, &mut qg, &mut resolver);
                assert_valid_page(&page5);
                assert!(page5.blocks.is_empty());
            })
            .expect("spawn constrained stack thread");
        handle.join().expect("thread must not overflow stack");
    }

    #[test]
    fn generic_and_en_profiles_keep_ruby_except_sesame_dots() {
        let xhtml = r#"<html><body>
            <p><ruby>漢字<rp>(</rp><rt>かんじ</rt><rp>)</rp></ruby> and <ruby>重点<rt>・・</rt></ruby>.</p>
        </body></html>"#;

        for profile in [NormalizerProfile::En, NormalizerProfile::Generic] {
            let mut qg = 1;
            let page = purify_xhtml(xhtml, profile, &mut qg, &mut no_images);
            assert_valid_page(&page);
            assert_eq!(
                page.blocks,
                vec![DocBlock::Paragraph {
                    idx: 0,
                    text: "<ruby>漢字<rt>かんじ</rt></ruby> and <em>重点</em>.".into(),
                    quote_group: None,
                }]
            );
        }
    }

    #[test]
    fn guards_zero_image_dims_and_empty_assets_and_ignored_elements() {
        let xhtml = r#"<html>
          <head><title>Ignored Title</title><script>var a = 1;</script></head>
          <body>
            <noscript>Ignored noscript</noscript>
            <nav epub:type="landmarks"><p>Skip landmarks</p></nav>
            <nav epub:type="page-list"><p>Skip page list</p></nav>
            <p style="color:red; DISPLAY : NONE !important;">Hidden style</p>
            <p><img src="zero_dim.jpg" /></p>
            <p><img src="empty_asset.jpg" /></p>
            <div><img src="spacer.gif" /></div>
            <p>◇　◇　◇</p>
            <p>Visible 3 &lt; 5 &amp; 7 &gt; 2 text.</p>
          </body>
        </html>"#;

        let mut resolver = |src: &str| -> Option<ResolvedImage> {
            match src {
                "zero_dim.jpg" => Some(ResolvedImage {
                    asset_name: "ok.jpg".into(),
                    width: Some(0),
                    height: Some(800),
                }),
                "empty_asset.jpg" => Some(ResolvedImage {
                    asset_name: "   ".into(),
                    width: Some(800),
                    height: Some(600),
                }),
                "spacer.gif" => Some(ResolvedImage {
                    asset_name: "spacer.gif".into(),
                    width: Some(16),
                    height: Some(16),
                }),
                _ => None,
            }
        };

        let mut qg = 1;
        let page = purify_xhtml(xhtml, NormalizerProfile::Ja, &mut qg, &mut resolver);
        assert_valid_page(&page);
        assert_eq!(
            page.blocks,
            vec![
                DocBlock::Illustration {
                    idx: 0,
                    asset: "ok.jpg".into(),
                    width: None,
                    height: Some(800),
                    layout: IllustrationLayout::Block,
                    caption: None,
                },
                DocBlock::SceneBreak {
                    idx: 1,
                    style: SceneBreakStyle::Ornament,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "Visible 3 &lt; 5 &amp; 7 &gt; 2 text.".into(),
                    quote_group: None,
                },
            ]
        );
    }

    #[test]
    fn standalone_img_and_svg_figure_and_fit_class_boundaries() {
        let mut resolver = |src: &str| -> Option<ResolvedImage> {
            match src {
                "svg_fig.jpg" => Some(ResolvedImage {
                    asset_name: "asset_svg_fig.jpg".into(),
                    width: Some(1000),
                    height: Some(1500),
                }),
                "benefit.jpg" => Some(ResolvedImage {
                    asset_name: "asset_benefit.jpg".into(),
                    width: Some(600),
                    height: Some(400),
                }),
                "fit_img.jpg" => Some(ResolvedImage {
                    asset_name: "asset_fit.jpg".into(),
                    width: Some(600),
                    height: Some(400),
                }),
                _ => None,
            }
        };

        let xhtml = r#"<html xmlns:xlink="http://www.w3.org/1999/xlink"><body>
            <p>Text keeps page non-pure.</p>
            <figure>
              <svg viewBox="0 0 1000 1500"><image xlink:href="svg_fig.jpg" /></svg>
              <figcaption>SVG Figure Caption</figcaption>
            </figure>
            <div class="benefit"><img src="benefit.jpg" /></div>
            <div class="image-fit"><img src="fit_img.jpg" /></div>
        </body></html>"#;

        let mut qg = 1;
        let page = purify_xhtml(xhtml, NormalizerProfile::En, &mut qg, &mut resolver);
        assert_valid_page(&page);
        assert_eq!(
            page.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "Text keeps page non-pure.".into(),
                    quote_group: None,
                },
                DocBlock::Illustration {
                    idx: 1,
                    asset: "asset_svg_fig.jpg".into(),
                    width: Some(1000),
                    height: Some(1500),
                    layout: IllustrationLayout::FullPage,
                    caption: Some("SVG Figure Caption".into()),
                },
                DocBlock::Illustration {
                    idx: 2,
                    asset: "asset_benefit.jpg".into(),
                    width: Some(600),
                    height: Some(400),
                    layout: IllustrationLayout::Block,
                    caption: None,
                },
                DocBlock::Illustration {
                    idx: 3,
                    asset: "asset_fit.jpg".into(),
                    width: Some(600),
                    height: Some(400),
                    layout: IllustrationLayout::FullPage,
                    caption: None,
                },
            ]
        );
    }

    #[test]
    fn edge_cases_hidden_footnote_multipair_ruby_small_dropcap_and_spacers() {
        let mut resolver = |src: &str| -> Option<ResolvedImage> {
            match src {
                "spacer.gif" => Some(ResolvedImage {
                    asset_name: "spacer.gif".into(),
                    width: Some(16),
                    height: Some(16),
                }),
                "drop48.png" => Some(ResolvedImage {
                    asset_name: "drop48.png".into(),
                    width: Some(48),
                    height: Some(48),
                }),
                "solo100.png" => Some(ResolvedImage {
                    asset_name: "solo100.png".into(),
                    width: Some(100),
                    height: Some(100),
                }),
                "g.png" => Some(ResolvedImage {
                    asset_name: "g.png".into(),
                    width: Some(32),
                    height: Some(32),
                }),
                _ => None,
            }
        };

        // Ja: spacer directly in body skipped, multi-pair ruby stripped, hidden aside footnote collected when referenced
        let ja_xhtml = r##"<html xmlns:epub="http://www.idpf.org/2007/ops"><body>
            <img src="spacer.gif" />
            <h2>第二節</h2>
            <div><img class="gaiji" src="g.png" alt="𠮷" />野さんの<ruby>超<rt>ちょう</rt>電<rt>でん</rt></ruby><a href="#hidden_fn">[1]</a>。</div>
            <section style="display:none">
              <aside epub:type="footnote" id="hidden_fn"><p>隠し脚注</p></aside>
            </section>
        </body></html>"##;

        let mut qg = 1;
        let ja_page = purify_xhtml(ja_xhtml, NormalizerProfile::Ja, &mut qg, &mut resolver);
        assert_valid_page(&ja_page);
        assert_eq!(
            ja_page.footnotes.get("hidden_fn").map(String::as_str),
            Some("隠し脚注")
        );
        assert_eq!(
            ja_page.blocks,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 2,
                    text: "第二節".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: r#"𠮷野さんの超電<sup data-fn="hidden_fn">[1]</sup>。"#.into(),
                    quote_group: None,
                },
            ]
        );

        // En: 48x48 dropcap stitches before gaiji check; whitespace-only <em> keeps space; standalone 100x100 with 1-char alt is Illustration
        let en_xhtml = r#"<html><body>
            <p><img class="dropcap" src="drop48.png" alt="O" />NCE upon<em> </em>a time.</p>
            <p><img src="solo100.png" alt="A" /></p>
        </body></html>"#;

        let en_page = purify_xhtml(en_xhtml, NormalizerProfile::En, &mut qg, &mut resolver);
        assert_valid_page(&en_page);
        assert_eq!(
            en_page.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "ONCE upon a time.".into(),
                    quote_group: None,
                },
                DocBlock::Illustration {
                    idx: 1,
                    asset: "solo100.png".into(),
                    width: Some(100),
                    height: Some(100),
                    layout: IllustrationLayout::Block,
                    caption: None,
                },
            ]
        );
    }

    #[test]
    fn malformed_xhtml_fallback_respects_threshold_and_skips_ruby_annotations() {
        let mut qg = 1;

        // >20 visible non-whitespace chars inside SVG <text> (walk_blocks yields empty) triggers fallback
        let fallback_xhtml = "<html><body><svg><text>Line one with 3 &lt; 5 &amp; symbols\nSecond visible line here</text></svg></body></html>";
        let page = purify_xhtml(
            fallback_xhtml,
            NormalizerProfile::En,
            &mut qg,
            &mut no_images,
        );
        assert_valid_page(&page);
        assert_eq!(
            page.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "Line one with 3 &lt; 5 &amp; symbols".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "Second visible line here".into(),
                    quote_group: None,
                },
            ]
        );

        // Exact 20 visible non-whitespace chars does NOT trigger fallback
        let exact_20 = format!(
            "<html><body><svg><text>{}</text></svg></body></html>",
            "a".repeat(20)
        );
        let page_20 = purify_xhtml(&exact_20, NormalizerProfile::En, &mut qg, &mut no_images);
        assert_valid_page(&page_20);
        assert!(page_20.blocks.is_empty());

        // Orphan <rt>/<rp> with >20 chars must NOT resurrect as fallback paragraphs
        let orphan_ruby = "<html><body><rt>これは二十文字以上の孤立したルビ注音テキストです</rt><rp>（括弧内の注音補助文字も無視されます）</rp></body></html>";
        let page_rt = purify_xhtml(orphan_ruby, NormalizerProfile::Ja, &mut qg, &mut no_images);
        assert_valid_page(&page_rt);
        assert!(page_rt.blocks.is_empty());
    }

    #[test]
    fn heading_image_fallback_and_resolve_image_memoization_and_short_circuit() {
        let xhtml = r#"<html><body>
            <h1><img src="banner.jpg" /></h1>
            <p><img class="gaiji" src="gaiji_class.png" alt="𠮷" />野さんと<em><img src="inline_em.png" /></em></p>
            <p><img src="banner.jpg" /></p>
        </body></html>"#;

        for profile in [NormalizerProfile::Ja, NormalizerProfile::En] {
            let mut counts: HashMap<String, usize> = HashMap::new();
            let mut resolver = |src: &str| -> Option<ResolvedImage> {
                *counts.entry(src.to_string()).or_insert(0) += 1;
                match src {
                    "banner.jpg" => Some(ResolvedImage {
                        asset_name: "asset_banner.jpg".into(),
                        width: Some(1200),
                        height: Some(300),
                    }),
                    "inline_em.png" => Some(ResolvedImage {
                        asset_name: "asset_inline_em.png".into(),
                        width: Some(500),
                        height: Some(500),
                    }),
                    _ => None,
                }
            };

            let mut qg = 1;
            let page = purify_xhtml(xhtml, profile, &mut qg, &mut resolver);
            assert_valid_page(&page);

            // banner.jpg appears in <h1> and <p> yet must only invoke resolve_image ONCE
            assert_eq!(counts.get("banner.jpg").copied(), Some(1));
            // class="gaiji" must short-circuit before calling resolve_image
            assert_eq!(counts.get("gaiji_class.png").copied(), None);
            // En short-circuits non-gaiji <img> inside <em> before calling resolve_image
            if profile == NormalizerProfile::En {
                assert_eq!(counts.get("inline_em.png").copied(), None);
            }
            assert_eq!(
                page.blocks,
                vec![
                    DocBlock::Illustration {
                        idx: 0,
                        asset: "asset_banner.jpg".into(),
                        width: Some(1200),
                        height: Some(300),
                        layout: IllustrationLayout::Block,
                        caption: None,
                    },
                    DocBlock::Paragraph {
                        idx: 1,
                        text: "𠮷野さんと".into(),
                        quote_group: None,
                    },
                    DocBlock::Illustration {
                        idx: 2,
                        asset: "asset_banner.jpg".into(),
                        width: Some(1200),
                        height: Some(300),
                        layout: IllustrationLayout::Block,
                        caption: None,
                    },
                ]
            );
        }
    }

    #[test]
    fn figure_without_image_and_leading_spacer_before_real_image_and_nested_figure() {
        let mut resolver = |src: &str| -> Option<ResolvedImage> {
            match src {
                "spacer16.gif" => Some(ResolvedImage {
                    asset_name: "spacer16.gif".into(),
                    width: Some(16),
                    height: Some(16),
                }),
                "real.jpg" => Some(ResolvedImage {
                    asset_name: "asset_real.jpg".into(),
                    width: Some(800),
                    height: Some(600),
                }),
                "nested.jpg" => Some(ResolvedImage {
                    asset_name: "asset_nested.jpg".into(),
                    width: Some(700),
                    height: Some(500),
                }),
                _ => None,
            }
        };

        let xhtml = r#"<html><body>
            <figure>
              <blockquote><p>Quoted prose inside a figure.</p></blockquote>
            </figure>
            <figure>
              <img src="spacer16.gif" />
              <img src="real.jpg" />
              <figcaption>Real illustration caption</figcaption>
            </figure>
            <figure>
              <figure>
                <img src="nested.jpg" />
                <figcaption>Nested figure caption</figcaption>
              </figure>
            </figure>
        </body></html>"#;

        let mut qg = 1;
        let page = purify_xhtml(xhtml, NormalizerProfile::En, &mut qg, &mut resolver);
        assert_valid_page(&page);
        assert_eq!(qg, 2);
        assert_eq!(
            page.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "Quoted prose inside a figure.".into(),
                    quote_group: Some(1),
                },
                DocBlock::Illustration {
                    idx: 1,
                    asset: "asset_real.jpg".into(),
                    width: Some(800),
                    height: Some(600),
                    layout: IllustrationLayout::Block,
                    caption: Some("Real illustration caption".into()),
                },
                DocBlock::Illustration {
                    idx: 2,
                    asset: "asset_nested.jpg".into(),
                    width: Some(700),
                    height: Some(500),
                    layout: IllustrationLayout::Block,
                    caption: Some("Nested figure caption".into()),
                },
            ]
        );
    }

    #[test]
    fn quote_group_post_increment_continuity_and_empty_blockquote() {
        let mut qg = 1;

        let page1_xhtml = r#"<html><body>
            <blockquote>   </blockquote>
            <blockquote><p>First quote.</p></blockquote>
            <blockquote>
              <blockquote><p>Leading nested quote.</p></blockquote>
              <p>Outer paragraph after nested quote.</p>
            </blockquote>
        </body></html>"#;
        let page1 = purify_xhtml(page1_xhtml, NormalizerProfile::En, &mut qg, &mut no_images);
        assert_valid_page(&page1);
        assert_eq!(qg, 3);
        assert_eq!(
            page1.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "First quote.".into(),
                    quote_group: Some(1),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "Leading nested quote.".into(),
                    quote_group: Some(2),
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "Outer paragraph after nested quote.".into(),
                    quote_group: Some(2),
                },
            ]
        );

        let page2_xhtml = "<html><body><blockquote><p>Next spine page quote.</p></blockquote></body></html>";
        let page2 = purify_xhtml(page2_xhtml, NormalizerProfile::En, &mut qg, &mut no_images);
        assert_valid_page(&page2);
        assert_eq!(qg, 4);
        assert_eq!(
            page2.blocks,
            vec![DocBlock::Paragraph {
                idx: 0,
                text: "Next spine page quote.".into(),
                quote_group: Some(3),
            }]
        );

        // Even if a caller passes 0, quote_group clamps to 1-based Some(1) and advances to 2
        let mut zero_qg = 0;
        let page3 = purify_xhtml(page2_xhtml, NormalizerProfile::En, &mut zero_qg, &mut no_images);
        assert_valid_page(&page3);
        assert_eq!(zero_qg, 2);
        assert_eq!(
            page3.blocks[0],
            DocBlock::Paragraph {
                idx: 0,
                text: "Next spine page quote.".into(),
                quote_group: Some(1),
            }
        );
    }

    #[test]
    fn inline_gaiji_and_dropcap_wrapped_in_span() {
        // Ja: gaiji wrapped in plain <span> at <p> start (dim-detected) and <span class="gaiji"> (short-circuited)
        let mut ja_calls = 0usize;
        let mut ja_resolver = |src: &str| -> Option<ResolvedImage> {
            ja_calls += 1;
            match src {
                "g32.png" => Some(ResolvedImage {
                    asset_name: "g32.png".into(),
                    width: Some(32),
                    height: Some(32),
                }),
                _ => None,
            }
        };
        let ja_xhtml = r#"<html><body>
            <p><span><img src="g32.png" alt="𠮷" /></span>野さんです。</p>
            <p><span class="gaiji"><img src="g_cls.png" alt="髙" /></span>橋さんです。</p>
        </body></html>"#;

        let mut qg = 1;
        let ja_page = purify_xhtml(ja_xhtml, NormalizerProfile::Ja, &mut qg, &mut ja_resolver);
        assert_valid_page(&ja_page);
        assert_eq!(ja_calls, 1); // g_cls.png short-circuited via parent <span class="gaiji">
        assert_eq!(
            ja_page.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "𠮷野さんです。".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "髙橋さんです。".into(),
                    quote_group: None,
                },
            ]
        );

        // En: drop-cap <img> wrapped in <span class="dropcap"> short-circuits resolve_image
        let mut en_calls = 0usize;
        let mut en_resolver = |_src: &str| -> Option<ResolvedImage> {
            en_calls += 1;
            None
        };
        let en_xhtml = r#"<html><body>
            <p><span class="dropcap"><img src="w.png" alt="W" /></span>HEN it began.</p>
        </body></html>"#;
        let en_page = purify_xhtml(en_xhtml, NormalizerProfile::En, &mut qg, &mut en_resolver);
        assert_valid_page(&en_page);
        assert_eq!(en_calls, 0);
        assert_eq!(
            en_page.blocks,
            vec![DocBlock::Paragraph {
                idx: 0,
                text: "WHEN it began.".into(),
                quote_group: None,
            }]
        );
    }

    #[test]
    fn hidden_footnotes_pruned_when_unreferenced_and_visible_wins_duplicate_and_multipara() {
        let xhtml = r##"<html xmlns:epub="http://www.idpf.org/2007/ops"><body>
            <p>Story body<a epub:type="noteref" href="#fn_used">[1]</a>.</p>
            <aside style="display:none" epub:type="footnote" id="fn_used">
              <p>First para.</p>
              <p>Second para.</p>
            </aside>
            <aside style="display:none" epub:type="footnote" id="fn_dead">
              <p>Unreferenced hidden note should be pruned.</p>
            </aside>
            <aside style="display:none" epub:type="footnote" id="fn_dup">Hidden version.</aside>
            <aside epub:type="footnote" id="fn_dup">Visible version wins.</aside>
        </body></html>"##;

        let mut qg = 1;
        let page = purify_xhtml(xhtml, NormalizerProfile::En, &mut qg, &mut no_images);
        assert_valid_page(&page);
        assert_eq!(
            page.blocks,
            vec![DocBlock::Paragraph {
                idx: 0,
                text: r#"Story body<sup data-fn="fn_used">[1]</sup>."#.into(),
                quote_group: None,
            }]
        );
        assert_eq!(
            page.footnotes.get("fn_used").map(String::as_str),
            Some("First para. Second para.")
        );
        assert!(!page.footnotes.contains_key("fn_dead"));
        assert_eq!(
            page.footnotes.get("fn_dup").map(String::as_str),
            Some("Visible version wins.")
        );
        assert_eq!(page.footnotes.len(), 2);
    }

    #[test]
    fn sibling_paragraphs_separated_by_double_br_preserve_blank_scene_break() {
        let xhtml = r#"<html><body>
            <br/><br/>
            <p>A</p><br/><br/><p>B</p>
            <br/><p>C</p>
            <p>D<br/><br/></p><p>E</p>
            <br/><br/><p>   </p><p>F</p>
            <br/><br/>
        </body></html>"#;

        let mut qg = 1;
        let page = purify_xhtml(xhtml, NormalizerProfile::En, &mut qg, &mut no_images);
        assert_valid_page(&page);
        assert_eq!(
            page.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "A".into(),
                    quote_group: None,
                },
                DocBlock::SceneBreak {
                    idx: 1,
                    style: SceneBreakStyle::Blank,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "B".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 3,
                    text: "C".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 4,
                    text: "D".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 5,
                    text: "E".into(),
                    quote_group: None,
                },
                DocBlock::SceneBreak {
                    idx: 6,
                    style: SceneBreakStyle::Blank,
                },
                DocBlock::Paragraph {
                    idx: 7,
                    text: "F".into(),
                    quote_group: None,
                },
            ]
        );
    }

    #[test]
    fn sibling_double_br_with_empty_p_before_br_and_trailing_br_inside_p() {
        let mut qg = 1;

        // Empty <p> between <p>A</p> and <br/><br/> must not erase saw_content
        let xhtml1 = "<html><body><p>A</p><p>   </p><br/><br/><p>B</p></body></html>";
        let page1 = purify_xhtml(xhtml1, NormalizerProfile::En, &mut qg, &mut no_images);
        assert_valid_page(&page1);
        assert_eq!(
            page1.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "A".into(),
                    quote_group: None,
                },
                DocBlock::SceneBreak {
                    idx: 1,
                    style: SceneBreakStyle::Blank,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "B".into(),
                    quote_group: None,
                },
            ]
        );

        // Trailing <br/><br/> inside <p>B<br/><br/></p> after inherited blank break must NOT leak to <p>C</p>
        let xhtml2 =
            "<html><body><p>A</p><br/><br/><p>B<br/><br/></p><p>C</p></body></html>";
        let page2 = purify_xhtml(xhtml2, NormalizerProfile::En, &mut qg, &mut no_images);
        assert_valid_page(&page2);
        assert_eq!(
            page2.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "A".into(),
                    quote_group: None,
                },
                DocBlock::SceneBreak {
                    idx: 1,
                    style: SceneBreakStyle::Blank,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "B".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 3,
                    text: "C".into(),
                    quote_group: None,
                },
            ]
        );
    }

    #[test]
    fn gaiji_before_ignored_sibling_and_after_empty_svg_and_en_many_spacers() {
        let mut resolver = |src: &str| -> Option<ResolvedImage> {
            match src {
                "g32.png" => Some(ResolvedImage {
                    asset_name: "g32.png".into(),
                    width: Some(32),
                    height: Some(32),
                }),
                "sp.gif" => Some(ResolvedImage {
                    asset_name: "sp.gif".into(),
                    width: Some(16),
                    height: Some(16),
                }),
                _ => None,
            }
        };

        // Ignored block sibling (<aside epub:type="footnote"> inside <div>, since HTML5 <aside> closes <p>)
        // and ignored inline footnote sibling inside <p> must not block gaiji inline detection
        let ignored_sib_xhtml = r#"<html xmlns:epub="http://www.idpf.org/2007/ops"><body>
            <div><img src="g32.png" alt="𠮷" /><aside epub:type="footnote" id="fn1">note</aside>野さん</div>
            <p><img src="g32.png" alt="𠮷" /><span class="footnote" id="fn2">note2</span>野さん</p>
        </body></html>"#;
        let mut qg = 1;
        let page1 = purify_xhtml(
            ignored_sib_xhtml,
            NormalizerProfile::Ja,
            &mut qg,
            &mut resolver,
        );
        assert_valid_page(&page1);
        assert_eq!(
            page1.blocks,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "𠮷野さん".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "𠮷野さん".into(),
                    quote_group: None,
                },
            ]
        );
        assert_eq!(page1.footnotes.get("fn1").map(String::as_str), Some("note"));
        assert_eq!(page1.footnotes.get("fn2").map(String::as_str), Some("note2"));

        // Empty <svg> must reset no_trailing_inline_text_in_run so subsequent gaiji before text survives
        let empty_svg_xhtml = r#"<html><body>
            <div><img src="sp.gif" /><svg><path d="M0 0"/></svg><img src="g32.png" alt="𠮷" />野さん</div>
        </body></html>"#;
        let page2 = purify_xhtml(
            empty_svg_xhtml,
            NormalizerProfile::Ja,
            &mut qg,
            &mut resolver,
        );
        assert_valid_page(&page2);
        assert_eq!(
            page2.blocks,
            vec![DocBlock::Paragraph {
                idx: 0,
                text: "𠮷野さん".into(),
                quote_group: None,
            }]
        );

        // En profile with 2,000 consecutive spacer <img> + trailing text must remain linear time
        let en_spacers = format!(
            "<html><body><div>{}Hello</div></body></html>",
            "<img src=\"sp.gif\" />".repeat(2000)
        );
        let page3 = purify_xhtml(&en_spacers, NormalizerProfile::En, &mut qg, &mut resolver);
        assert_valid_page(&page3);
        assert_eq!(
            page3.blocks,
            vec![DocBlock::Paragraph {
                idx: 0,
                text: "Hello".into(),
                quote_group: None,
            }]
        );
    }
}
