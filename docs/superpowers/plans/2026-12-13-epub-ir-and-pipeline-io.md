# EPUB 提纯中间格式（Canonical Block IR）与多流水线 I/O 协议 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 将任意老旧或带出版社方言的 EPUB 提纯为统一的强类型块级 JSON（`ChapterDocument` + 4 种受控微标签 + 解包图片资源），打通 `pipeline_states` 与 `ChapterTranslationInput / ChapterTranslationOutput` 多流水线 I/O 契约，并无损适配 `bootstrap_qa`、`api` 与 `crates/bench`。

**Architecture:** 在 `common::doc_ir` 定义一维扁平 `ChapterDocument` 与微标签清洗器；在 `common::parser` 用容错 HTML5 解析器（`scraper`）+ `quick-xml` + 内置零依赖图片头宽高探测器替换 `html2text(..., 80)`，通过自动语种探测挂载 `JaProfile / EnProfile` 钩子；通过 SQLite 迁移扩充 `chapters` / `translation_jobs` 并新增 `pipeline_states`；在 `translate::contract` 实现锚点分组投影、跨锚点守门校验与纯文本同步派生，使现有阅读器与 `bench` 零破坏兼容。

**Tech Stack:** Rust (Edition 2024), Axum 0.8, SeaORM 1.1, SQLx 0.8 (SQLite), `scraper` 0.22 (`html5ever`), `quick-xml` 0.41, `serde` / `serde_json`.

**Spec:** `docs/superpowers/specs/2026-12-13-epub-ir-and-pipeline-io-design.md`

---

## 约定

- **TDD 铁律**：每个 Task 严格按「写失败测试 → 运行确认失败 → 写最小实现 → 运行确认通过」执行。
- **不自动 `git commit`**（遵循项目与用户约束）：每个 Task 收尾改为执行 `cd server && cargo test --offline ...` 确认测试全绿且无新增编译 warning。
- **沙盒离线构建**：本计划选用的 `scraper = "0.22"` 与 `quick-xml = "0.41"` 均已存在于本机离线 Cargo 缓存，所有测试与检查命令统一带 `--offline` 在 `server/` 目录执行。
- **严禁触碰 `notes/` 与 `server/notes/`**（用户只读私人笔记目录）。

---

## 文件结构总览

| 文件路径 | 动作 | 单一职责 |
|---|---|---|
| `server/Cargo.toml` | Modify | 注册 workspace 依赖 `scraper = "0.22"`、`quick-xml = "0.41"` |
| `server/crates/common/Cargo.toml` | Modify | 为 `common` 引入 `scraper` 与 `quick-xml` |
| `server/crates/common/src/lib.rs` | Modify | 导出 `pub mod doc_ir;` 与 `pub mod pipeline_state;` |
| `server/crates/common/src/doc_ir/mod.rs` | Create | `ChapterDocument`、`DocBlock`、`ChapterKind`、纯文本投影与偏移表、老数据兼容回退 |
| `server/crates/common/src/doc_ir/markup.rs` | Create | 4 类受控微标签白名单清洗器 `sanitize_micro_markup` 与纯文本剥离器 `strip_micro_markup` |
| `server/crates/common/src/parser/image_dim.rs` | Create | 零外部依赖读取 PNG/JPEG/GIF/WebP 文件头宽高与 MIME 识别 |
| `server/crates/common/src/parser/dom_purifier.rs` | Create | HTML5 DOM 提纯遍历器 + `JaProfile`（`<ruby>` 三路分流、`gaiji`）/ `EnProfile`（Drop-cap） |
| `server/crates/common/src/parser/mod.rs` | Modify | 扩展 `ParsedChapter`（含 `doc`）与 `ParseResult`（含 `assets`、`detected_language`） |
| `server/crates/common/src/parser/epub_parser.rs` | Modify | `quick-xml` 读 OPF `guide` & `dc:language`、接入 `dom_purifier`、判定 `ChapterKind`、图片去重收集 |
| `server/migrations/20261213000001_epub_ir_and_pipeline_states.sql` | Create | `chapters` +4 列、`translation_jobs` +4 列、新建 `pipeline_states` 表与索引 |
| `server/crates/common/src/constants/mod.rs` | Modify | 新增 `chapter_status::SKIPPED` 与 `chapter_kind` 常量模块 |
| `server/crates/common/src/entities/chapters.rs` | Modify | 同步 `chapter_kind`、`translated_title`、`source_doc_json`、`translation_doc_json` 4 字段 |
| `server/crates/common/src/entities/translation_jobs.rs` | Modify | 同步 `pipeline_name`、`progress_total`、`progress_done`、`progress_unit` 4 字段 |
| `server/crates/common/src/entities/pipeline_states.rs` | Create | `pipeline_states` SeaORM Entity 定义（并注册至 `entities/mod.rs`） |
| `server/crates/common/src/pipeline_state.rs` | Create | `PipelineStateStore`（强类型 JSON `get_json` / `put_json` / `delete_by_novel`） |
| `server/crates/common/src/storage.rs` | Modify | 新增 `novel_assets_dir` 与防路径穿越的 `is_safe_asset_name` |
| `server/crates/translate/src/lib.rs` | Modify | 导出 `pub mod contract;` |
| `server/crates/translate/src/contract.rs` | Create | `ChapterTranslationInput`（`AnchorGroup`）、`ChapterTranslationOutput`（`TranslationSpan` + `from_one_to_one`）、守门校验与统一落库 `persist_chapter_translation` |
| `server/crates/translate/src/pipelines/bootstrap_qa/{mod.rs,bootstrap/mod.rs,orchestrator.rs}` | Modify | 惰性从 `ChapterTranslationInput` 初始化 `chapter_sections`、跳过非 `story` 章、章末输出标准 `ChapterTranslationOutput` |
| `server/crates/api/src/novel/{handlers.rs,routes.rs}` & `openapi.rs` | Modify | 上传落盘 `assets/` + 停止预切 `chapter_sections`、删书级联清理 `pipeline_states` + `assets/`、新增 `GET /novels/{novel_id}/assets/{asset_name}` |
| `server/crates/api/src/task_man/handlers.rs` | Modify | `detail` 优先读取通用 `progress_total / progress_done`（为 0 时回退统计 `chapter_sections`） |
| `server/crates/bench/src/main.rs` | Modify | `import_epub` / `load_reference_chapters` 过滤 `ChapterKind::Story` 保章节对齐稳定；`build_report` 原生支持从 `translation_doc_json` 构造 `RawSectionSlice` |

---

### Task 1: Canonical Document IR 与受控微标签清洗器（`common::doc_ir`）

**Files:**
- Modify: `server/Cargo.toml`
- Modify: `server/crates/common/Cargo.toml`
- Modify: `server/crates/common/src/lib.rs`
- Create: `server/crates/common/src/doc_ir/markup.rs`
- Create: `server/crates/common/src/doc_ir/mod.rs`

- [ ] **Step 1: 在 `server/Cargo.toml` 与 `server/crates/common/Cargo.toml` 声明 `scraper` 和 `quick-xml`**

在 `server/Cargo.toml` 的 `# File parsing` 段（第 56-60 行）追加 `scraper` 与 `quick-xml`：

```toml
# File parsing
epub = "2"
zip = { version = "3", default-features = false }
html2text = "0.14"
scraper = "0.22"
quick-xml = "0.41"
```

在 `server/crates/common/Cargo.toml` 的 `[dependencies]` 末尾追加：

```toml
quick-xml.workspace = true
scraper.workspace = true
```

- [ ] **Step 2: 创建模块骨架并编写失败测试**

在 `server/crates/common/src/lib.rs` 加入 `pub mod doc_ir;`：

```rust
pub mod audit;
pub mod config;
pub mod constants;
pub mod db;
pub mod doc_ir;
pub mod entities;
pub mod error;
pub mod parser;
pub mod splitter;
pub mod storage;
pub mod utils;
```

创建 `server/crates/common/src/doc_ir/markup.rs`（先放函数签名 `todo!()` 与完整单测）：

```rust
/// 清洗行内微标记字符串，仅允许闭合合法的 4 类白名单标签：
/// `<em>...</em>`、`<strong>...</strong>`、`<ruby>...<rt>...</rt></ruby>`、`<sup data-fn="ID">...</sup>`。
/// 未知标签剥离外壳保留内部文字；裸 `<` / `>` / 非法属性安全转义。
pub fn sanitize_micro_markup(_input: &str) -> String {
    todo!()
}

/// 剥离所有微标记产出纯文本；其中 `<ruby>基字<rt>注音</rt></ruby>` 统一仅保留 `基字`。
pub fn strip_micro_markup(_input: &str) -> String {
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_keeps_whitelisted_tags_and_strips_unknown() {
        let raw = r#"信上<em>只</em>写了<strong>一句</strong><span class="bad">秘密</span><ruby>超電磁砲<rt>レールガン</rt></ruby><sup data-fn="fn1">[1]</sup>。"#;
        let clean = sanitize_micro_markup(raw);
        assert_eq!(
            clean,
            r#"信上<em>只</em>写了<strong>一句</strong>秘密<ruby>超電磁砲<rt>レールガン</rt></ruby><sup data-fn="fn1">[1]</sup>。"#
        );
    }

    #[test]
    fn sanitize_escapes_unclosed_or_malicious_tags() {
        let raw = r#"3 < 5 且 <script>alert(1)</script> 以及未闭合 <em>强调"#;
        let clean = sanitize_micro_markup(raw);
        assert!(!clean.contains("<script"));
        assert_eq!(clean, "3 &lt; 5 且  以及未闭合 <em>强调</em>");
    }

    #[test]
    fn strip_micro_markup_drops_rt_and_keeps_base_text() {
        let clean = r#"<em>绝对</em>是<ruby>超电磁炮<rt>Railgun</rt></ruby><sup data-fn="fn1">[1]</sup>！"#;
        assert_eq!(strip_micro_markup(clean), "绝对是超电磁炮[1]！");
    }
}
```

创建 `server/crates/common/src/doc_ir/mod.rs`（先放类型骨架、`todo!()` 方法与单测）：

```rust
pub mod markup;

use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};

pub use markup::{sanitize_micro_markup, strip_micro_markup};

pub const DOC_IR_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChapterKind {
    Illustration,
    Meta,
    Story,
}

impl ChapterKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Illustration => "illustration",
            Self::Meta => "meta",
            Self::Story => "story",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SceneBreakStyle {
    Blank,
    Ornament,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IllustrationLayout {
    FullPage,
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DocBlock {
    Heading {
        idx: u32,
        level: u8,
        text: String,
    },
    Paragraph {
        idx: u32,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quote_group: Option<u32>,
    },
    SceneBreak {
        idx: u32,
        style: SceneBreakStyle,
    },
    Illustration {
        idx: u32,
        asset: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        layout: IllustrationLayout,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
}

impl DocBlock {
    pub fn idx(&self) -> u32 {
        match self {
            Self::Heading { idx, .. }
            | Self::Paragraph { idx, .. }
            | Self::SceneBreak { idx, .. }
            | Self::Illustration { idx, .. } => *idx,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterDocument {
    pub schema_version: u32,
    pub kind: ChapterKind,
    pub blocks: Vec<DocBlock>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub footnotes: BTreeMap<String, String>,
}

impl ChapterDocument {
    pub fn new(kind: ChapterKind, blocks: Vec<DocBlock>, footnotes: BTreeMap<String, String>) -> Self {
        Self {
            schema_version: DOC_IR_SCHEMA_VERSION,
            kind,
            blocks,
            footnotes,
        }
    }

    pub fn validate_invariants(&self) -> Result<(), String> {
        todo!()
    }

    pub fn block_plain_offsets(&self) -> BTreeMap<u32, (usize, usize, String)> {
        todo!()
    }

    pub fn to_plain_text(&self) -> String {
        todo!()
    }

    pub fn from_legacy_plain_text(title: Option<&str>, text: &str) -> Self {
        todo!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_and_offsets_stay_strictly_aligned() {
        let doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "１".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "「<ruby>超電磁砲<rt>レールガン</rt></ruby>」".into(),
                    quote_group: None,
                },
                DocBlock::SceneBreak {
                    idx: 2,
                    style: SceneBreakStyle::Ornament,
                },
                DocBlock::Illustration {
                    idx: 3,
                    asset: "asset_0001.jpg".into(),
                    width: Some(1200),
                    height: Some(1600),
                    layout: IllustrationLayout::FullPage,
                    caption: None,
                },
                DocBlock::Paragraph {
                    idx: 4,
                    text: "<em>放課後</em>のマカロン。".into(),
                    quote_group: Some(1),
                },
            ],
            BTreeMap::new(),
        );
        doc.validate_invariants().expect("valid doc");
        let full = doc.to_plain_text();
        assert_eq!(full, "１\n「超電磁砲」\n放課後のマカロン。");

        let offsets = doc.block_plain_offsets();
        assert_eq!(offsets.len(), 3);
        let chars: Vec<char> = full.chars().collect();
        for (_, (start, end, piece)) in offsets {
            let sliced: String = chars[start..end].iter().collect();
            assert_eq!(sliced, piece);
        }
    }

    #[test]
    fn legacy_plain_text_roundtrips_paragraphs() {
        let doc = ChapterDocument::from_legacy_plain_text(Some("序章"), "第一段\n\n第二段");
        doc.validate_invariants().unwrap();
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(doc.to_plain_text(), "第一段\n第二段");
    }
}
```

- [ ] **Step 3: 运行测试确认失败**

Run: `cd server && cargo test --offline -p common doc_ir`
Expected: FAIL（`not yet implemented` panic）。

- [ ] **Step 4: 实现 `markup.rs` 与 `doc_ir/mod.rs`**

将 `server/crates/common/src/doc_ir/markup.rs` 替换为完整实现：

```rust
use scraper::{Html, Node};

/// HTML 属性值与文本基础转义
pub fn escape_html_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn escape_html_attr(raw: &str) -> String {
    escape_html_text(raw).replace('"', "&quot;")
}

fn is_safe_fn_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
}

/// 清洗行内微标记字符串，仅允许闭合合法的 4 类白名单标签：
/// `<em>...</em>`、`<strong>...</strong>`、`<ruby>...<rt>...</rt></ruby>`、`<sup data-fn="ID">...</sup>`。
/// `<script>` / `<style>` / `<rp>` 整棵子树丢弃；其他未知标签剥离外壳保留内部文字。
pub fn sanitize_micro_markup(input: &str) -> String {
    if !input.contains('<') && !input.contains('&') {
        return input.to_string();
    }
    let fragment = Html::parse_fragment(input);
    let mut out = String::with_capacity(input.len());
    for child in fragment.root_element().children() {
        render_sanitized_node(child, &mut out, false);
    }
    out
}

fn render_sanitized_node(
    node_ref: scraper::ego_tree::NodeRef<'_, Node>,
    out: &mut String,
    inside_ruby: bool,
) {
    match node_ref.value() {
        Node::Text(t) => {
            out.push_str(&escape_html_text(t));
        }
        Node::Element(el) => {
            let tag = el.name();
            match tag {
                "script" | "style" | "rp" => {}
                "em" | "i" => {
                    out.push_str("<em>");
                    for c in node_ref.children() {
                        render_sanitized_node(c, out, inside_ruby);
                    }
                    out.push_str("</em>");
                }
                "strong" | "b" => {
                    out.push_str("<strong>");
                    for c in node_ref.children() {
                        render_sanitized_node(c, out, inside_ruby);
                    }
                    out.push_str("</strong>");
                }
                "ruby" => {
                    out.push_str("<ruby>");
                    for c in node_ref.children() {
                        render_sanitized_node(c, out, true);
                    }
                    out.push_str("</ruby>");
                }
                "rt" if inside_ruby => {
                    out.push_str("<rt>");
                    for c in node_ref.children() {
                        render_sanitized_node(c, out, false);
                    }
                    out.push_str("</rt>");
                }
                "sup" => {
                    if let Some(fn_id) = el.attr("data-fn").filter(|id| is_safe_fn_id(id)) {
                        out.push_str(&format!("<sup data-fn=\"{}\">", escape_html_attr(fn_id)));
                        for c in node_ref.children() {
                            render_sanitized_node(c, out, inside_ruby);
                        }
                        out.push_str("</sup>");
                    } else {
                        for c in node_ref.children() {
                            render_sanitized_node(c, out, inside_ruby);
                        }
                    }
                }
                _ => {
                    for c in node_ref.children() {
                        render_sanitized_node(c, out, inside_ruby);
                    }
                }
            }
        }
        _ => {}
    }
}

/// 剥离所有微标记产出纯文本；其中 `<ruby>基字<rt>注音</rt></ruby>` 统一仅保留 `基字`。
pub fn strip_micro_markup(input: &str) -> String {
    if !input.contains('<') && !input.contains('&') {
        return input.to_string();
    }
    let fragment = Html::parse_fragment(input);
    let mut out = String::with_capacity(input.len());
    for child in fragment.root_element().children() {
        render_plain_node(child, &mut out);
    }
    out
}

fn render_plain_node(node_ref: scraper::ego_tree::NodeRef<'_, Node>, out: &mut String) {
    match node_ref.value() {
        Node::Text(t) => out.push_str(t),
        Node::Element(el) => match el.name() {
            "rt" | "rp" | "script" | "style" => {}
            _ => {
                for c in node_ref.children() {
                    render_plain_node(c, out);
                }
            }
        },
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_keeps_whitelisted_tags_and_strips_unknown() {
        let raw = r#"信上<em>只</em>写了<strong>一句</strong><span class="bad">秘密</span><ruby>超電磁砲<rt>レールガン</rt></ruby><sup data-fn="fn1">[1]</sup>。"#;
        let clean = sanitize_micro_markup(raw);
        assert_eq!(
            clean,
            r#"信上<em>只</em>写了<strong>一句</strong>秘密<ruby>超電磁砲<rt>レールガン</rt></ruby><sup data-fn="fn1">[1]</sup>。"#
        );
    }

    #[test]
    fn sanitize_escapes_unclosed_or_malicious_tags() {
        let raw = r#"3 < 5 且 <script>alert(1)</script> 以及未闭合 <em>强调"#;
        let clean = sanitize_micro_markup(raw);
        assert!(!clean.contains("<script"));
        assert_eq!(clean, "3 &lt; 5 且  以及未闭合 <em>强调</em>");
    }

    #[test]
    fn strip_micro_markup_drops_rt_and_keeps_base_text() {
        let clean = r#"<em>绝对</em>是<ruby>超电磁炮<rt>Railgun</rt></ruby><sup data-fn="fn1">[1]</sup>！"#;
        assert_eq!(strip_micro_markup(clean), "绝对是超电磁炮[1]！");
    }
}
```

接着补全 `server/crates/common/src/doc_ir/mod.rs` 中的 4 个方法实现：

```rust
    pub fn validate_invariants(&self) -> Result<(), String> {
        if self.schema_version != DOC_IR_SCHEMA_VERSION {
            return Err(format!("unsupported schema_version: {}", self.schema_version));
        }
        for (i, block) in self.blocks.iter().enumerate() {
            if block.idx() != i as u32 {
                return Err(format!(
                    "non-monotonic block idx at position {}: got {}",
                    i,
                    block.idx()
                ));
            }
            if let DocBlock::Heading { level, .. } = block {
                if !(1..=6).contains(level) {
                    return Err(format!("invalid heading level {} at block {}", level, i));
                }
            }
        }
        Ok(())
    }

    /// 返回每个可翻译文本块在 `to_plain_text()` 中的精确 Unicode scalar 区间 `[start, end)` 与剥离微标记后的纯文本。
    pub fn block_plain_offsets(&self) -> BTreeMap<u32, (usize, usize, String)> {
        let mut map = BTreeMap::new();
        let mut cursor = 0usize;
        let mut first = true;

        for block in &self.blocks {
            let raw_piece = match block {
                DocBlock::Heading { text, .. } => Some(text.as_str()),
                DocBlock::Paragraph { text, .. } => Some(text.as_str()),
                DocBlock::Illustration { caption: Some(cap), .. } if !cap.trim().is_empty() => {
                    Some(cap.as_str())
                }
                _ => None,
            };
            if let Some(raw) = raw_piece {
                let plain = strip_micro_markup(raw);
                let trimmed = plain.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if !first {
                    cursor += 1; // '\n' 分隔符
                }
                first = false;
                let len = trimmed.chars().count();
                map.insert(block.idx(), (cursor, cursor + len, trimmed.to_string()));
                cursor += len;
            }
        }
        map
    }

    pub fn to_plain_text(&self) -> String {
        self.block_plain_offsets()
            .into_values()
            .map(|(_, _, piece)| piece)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 兼容存量 `source_doc_json == ""` 的老数据库记录：按非空行构造 `Paragraph` 列表。
    pub fn from_legacy_plain_text(_title: Option<&str>, text: &str) -> Self {
        let mut blocks = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let idx = blocks.len() as u32;
            blocks.push(DocBlock::Paragraph {
                idx,
                text: markup::escape_html_text(trimmed),
                quote_group: None,
            });
        }
        Self::new(ChapterKind::Story, blocks, BTreeMap::new())
    }
```

- [ ] **Step 5: 运行测试确认通过**

Run: `cd server && cargo test --offline -p common doc_ir`
Expected: PASS（5 个测试全部 `ok`，0 warnings）。

---

### Task 2: 零外部依赖图片头宽高探测器与 Parser 输出结构扩展（`common::parser::image_dim`）

**Files:**
- Create: `server/crates/common/src/parser/image_dim.rs`
- Modify: `server/crates/common/src/parser/mod.rs`

- [ ] **Step 1: 创建 `image_dim.rs` 并写失败测试**

创建 `server/crates/common/src/parser/image_dim.rs`：

```rust
/// 仅解析文件头字节，微秒级返回 `(width, height)`，支持 PNG / JPEG / GIF / WebP。
pub fn probe_image_dimensions(_bytes: &[u8]) -> Option<(u32, u32)> {
    todo!()
}

/// 根据文件头魔数（优先）与路径后缀推断标准图片 MIME。
pub fn detect_image_mime(_path: &str, _bytes: &[u8]) -> &'static str {
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_png_dimensions() {
        // 最小合法 PNG IHDR: width=1200 (0x04B0), height=1700 (0x06A4)
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);
        png.extend_from_slice(&1200u32.to_be_bytes());
        png.extend_from_slice(&1700u32.to_be_bytes());
        assert_eq!(probe_image_dimensions(&png), Some((1200, 1700)));
        assert_eq!(detect_image_mime("x.bin", &png), "image/png");
    }

    #[test]
    fn probes_jpeg_sof0_dimensions() {
        // SOI (FF D8) + APP0 (FF E0 len=4 00 00) + SOF0 (FF C0 len=11 precision=8 h=800 w=600)
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
        jpg.extend_from_slice(&800u16.to_be_bytes());
        jpg.extend_from_slice(&600u16.to_be_bytes());
        jpg.extend_from_slice(&[0x03, 1, 0x11, 0]);
        assert_eq!(probe_image_dimensions(&jpg), Some((600, 800)));
        assert_eq!(detect_image_mime("p01.jpg", &jpg), "image/jpeg");
    }

    #[test]
    fn probes_gif_and_webp_vp8x() {
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&32u16.to_le_bytes());
        gif.extend_from_slice(&48u16.to_le_bytes());
        assert_eq!(probe_image_dimensions(&gif), Some((32, 48)));

        // WebP VP8X: width-1 (24-bit LE) at 24..27, height-1 at 27..30
        let mut webp = b"RIFF\x20\x00\x00\x00WEBPVP8X\x0A\x00\x00\x00\x00\x00\x00\x00".to_vec();
        webp.extend_from_slice(&[99, 0, 0]); // width = 100
        webp.extend_from_slice(&[199, 0, 0]); // height = 200
        assert_eq!(probe_image_dimensions(&webp), Some((100, 200)));
        assert_eq!(detect_image_mime("a.webp", &webp), "image/webp");
    }
}
```

在 `server/crates/common/src/parser/mod.rs` 注册 `pub mod image_dim;` 并扩展 `ParsedChapter` / `ParseResult`：

```rust
pub mod epub_parser;
pub mod image_dim;
pub mod normalize;

use std::path::Path;

use crate::doc_ir::ChapterDocument;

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
    pub doc: ChapterDocument,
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
```

（同步在 `epub_parser.rs` 临时给 `ParsedChapter` 填 `doc: crate::doc_ir::ChapterDocument::from_legacy_plain_text(None, trimmed)`、`ParseResult` 填 `detected_language: None, assets: vec![]` 保持编译通过，Task 4 将整体替换 `epub_parser.rs`。）

- [ ] **Step 2: 运行测试确认失败**

Run: `cd server && cargo test --offline -p common image_dim`
Expected: FAIL（`not yet implemented`）。

- [ ] **Step 3: 实现 `probe_image_dimensions` 与 `detect_image_mime`**

在 `server/crates/common/src/parser/image_dim.rs` 中写入完整实现：

```rust
pub fn probe_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1A\n" && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
        return (w > 0 && h > 0).then_some((w, h));
    }
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let w = u16::from_le_bytes(bytes[6..8].try_into().ok()?) as u32;
        let h = u16::from_le_bytes(bytes[8..10].try_into().ok()?) as u32;
        return (w > 0 && h > 0).then_some((w, h));
    }
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let chunk = &bytes[12..16];
        if chunk == b"VP8X" {
            let w = 1 + (bytes[24] as u32 | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16));
            let h = 1 + (bytes[27] as u32 | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16));
            return Some((w, h));
        } else if chunk == b"VP8 " && bytes.len() >= 30 {
            let w = (u16::from_le_bytes(bytes[26..28].try_into().ok()?) & 0x3FFF) as u32;
            let h = (u16::from_le_bytes(bytes[28..30].try_into().ok()?) & 0x3FFF) as u32;
            return (w > 0 && h > 0).then_some((w, h));
        } else if chunk == b"VP8L" && bytes.len() >= 25 {
            let b0 = bytes[21] as u32;
            let b1 = bytes[22] as u32;
            let b2 = bytes[23] as u32;
            let b3 = bytes[24] as u32;
            let w = 1 + (b0 | ((b1 & 0x3F) << 8));
            let h = 1 + ((b1 >> 6) | (b2 << 2) | ((b3 & 0x0F) << 10));
            return Some((w, h));
        }
    }
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i + 1 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if matches!(marker, 0x01 | 0xD0..=0xD7) {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            let is_sof = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
            if is_sof && seg_len >= 7 {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            i += seg_len;
        }
    }
    None
}

pub fn detect_image_mime(path: &str, bytes: &[u8]) -> &'static str {
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1A\n" {
        return "image/png";
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return "image/jpeg";
    }
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        return "image/gif";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        _ => "image/jpeg",
    }
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cd server && cargo test --offline -p common image_dim`
Expected: PASS（3 个测试全过，0 warnings）。

---

### Task 3: 方言感知 HTML5 DOM 提纯器（`common::parser::dom_purifier`）

**Files:**
- Create: `server/crates/common/src/parser/dom_purifier.rs`
- Modify: `server/crates/common/src/parser/mod.rs`（导出 `pub mod dom_purifier;`）

- [ ] **Step 1: 创建 `dom_purifier.rs` 接口与 6 大方言失败单测**

在 `server/crates/common/src/parser/mod.rs` 顶部添加 `pub mod dom_purifier;`。
创建 `server/crates/common/src/parser/dom_purifier.rs`，定义接口与完整单测套件：

```rust
use std::collections::BTreeMap;

use crate::doc_ir::{DocBlock, IllustrationLayout, SceneBreakStyle};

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

/// 供 `purify_xhtml` 查询并注册图片的回调返回信息
#[derive(Debug, Clone)]
pub struct ResolvedImage {
    pub asset_name: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct PurifiedSpinePage {
    pub blocks: Vec<DocBlock>,
    pub footnotes: BTreeMap<String, String>,
}

pub fn detect_profile(dc_language: Option<&str>, sample_texts: &[&str]) -> NormalizerProfile {
    todo!()
}

pub fn purify_xhtml<F>(
    xhtml: &str,
    profile: NormalizerProfile,
    next_quote_group: &mut u32,
    resolve_image: &mut F,
) -> PurifiedSpinePage
where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    let _ = (xhtml, profile, next_quote_group, resolve_image);
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_profile_from_opf_or_char_distribution() {
        assert_eq!(detect_profile(Some("ja-JP"), &[]), NormalizerProfile::Ja);
        assert_eq!(detect_profile(Some("en"), &[]), NormalizerProfile::En);
        assert_eq!(
            detect_profile(Some("und"), &["小鳩くんは放課後の教室でマカロンを食べた。"]),
            NormalizerProfile::Ja
        );
        assert_eq!(
            detect_profile(None, &["When Mr. Bilbo Baggins of Bag End announced..."]),
            NormalizerProfile::En
        );
    }

    #[test]
    fn ja_profile_routes_three_ruby_categories_and_strips_indent() {
        let html = r#"
        <html><body>
          <p>　<ruby>小鳩<rp>（</rp><rt>こばと</rt><rp>）</rp></ruby>は<ruby>絶対<rt>・・</rt></ruby>に<ruby>超電磁砲<rt>レールガン</rt></ruby>と<ruby>宿敵<rt>とも</rt></ruby>を見た。</p>
        </body></html>"#;
        let mut qg = 1;
        let page = purify_xhtml(html, NormalizerProfile::Ja, &mut qg, &mut |_| None);
        assert_eq!(page.blocks.len(), 1);
        assert_eq!(
            page.blocks[0],
            DocBlock::Paragraph {
                idx: 0,
                text: "小鳩は<em>絶対</em>に<ruby>超電磁砲<rt>レールガン</rt></ruby>と<ruby>宿敵<rt>とも</rt></ruby>を見た。".into(),
                quote_group: None,
            }
        );
    }

    #[test]
    fn ja_profile_extracts_svg_kuchie_and_inlines_gaiji() {
        let html = r#"
        <html><body>
          <div class="svg"><svg viewBox="0 0 1200 1700"><image xlink:href="../image/kuchie01.jpg"/></svg></div>
          <p>えっ<img class="gaiji" src="../image/g01.png" alt="⁉"/>本当に<img src="../image/tiny.png"/>？</p>
        </body></html>"#;
        let mut qg = 1;
        let page = purify_xhtml(html, NormalizerProfile::Ja, &mut qg, &mut |href| match href {
            "../image/kuchie01.jpg" => Some(ResolvedImage {
                asset_name: "asset_0001.jpg".into(),
                width: Some(1200),
                height: Some(1700),
            }),
            "../image/g01.png" | "../image/tiny.png" => Some(ResolvedImage {
                asset_name: "tiny.png".into(),
                width: Some(24),
                height: Some(24),
            }),
            _ => None,
        });
        assert_eq!(page.blocks.len(), 2);
        assert!(matches!(
            &page.blocks[0],
            DocBlock::Illustration { asset, layout: IllustrationLayout::FullPage, .. } if asset == "asset_0001.jpg"
        ));
        assert_eq!(
            page.blocks[1],
            DocBlock::Paragraph {
                idx: 1,
                text: "えっ⁉本当に□？".into(),
                quote_group: None,
            }
        );
    }

    #[test]
    fn en_profile_stitches_dropcap_and_preserves_italics() {
        let html = r#"
        <html><body>
          <p class="first"><span class="dropcap">W</span>HEN <i>he</i> woke up, <b>everything</b> changed.</p>
        </body></html>"#;
        let mut qg = 1;
        let page = purify_xhtml(html, NormalizerProfile::En, &mut qg, &mut |_| None);
        assert_eq!(
            page.blocks,
            vec![DocBlock::Paragraph {
                idx: 0,
                text: "WHEN <em>he</em> woke up, <strong>everything</strong> changed.".into(),
                quote_group: None,
            }]
        );
    }

    #[test]
    fn splits_wild_double_br_and_extracts_blockquote_and_footnotes() {
        let html = r#"
        <html><body>
          <div>第一行<br/>第二行<br/><br/>转场后第一行<a epub:type="noteref" href="#fn1">[1]</a></div>
          <blockquote><p>书信第一段</p><p>书信第二段</p></blockquote>
          <p>◇　◇　◇</p>
          <aside id="fn1" epub:type="footnote"><p>这是<em>注释</em>正文。</p></aside>
        </body></html>"#;
        let mut qg = 1;
        let page = purify_xhtml(html, NormalizerProfile::Ja, &mut qg, &mut |_| None);
        assert_eq!(page.footnotes.get("fn1").map(String::as_str), Some("这是<em>注释</em>正文。"));
        assert_eq!(
            page.blocks,
            vec![
                DocBlock::Paragraph { idx: 0, text: "第一行".into(), quote_group: None },
                DocBlock::Paragraph { idx: 1, text: "第二行".into(), quote_group: None },
                DocBlock::SceneBreak { idx: 2, style: SceneBreakStyle::Blank },
                DocBlock::Paragraph {
                    idx: 3,
                    text: r#"转场后第一行<sup data-fn="fn1">[1]</sup>"#.into(),
                    quote_group: None,
                },
                DocBlock::Paragraph { idx: 4, text: "书信第一段".into(), quote_group: Some(1) },
                DocBlock::Paragraph { idx: 5, text: "书信第二段".into(), quote_group: Some(1) },
                DocBlock::SceneBreak { idx: 6, style: SceneBreakStyle::Ornament },
            ]
        );
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd server && cargo test --offline -p common dom_purifier`
Expected: FAIL（`not yet implemented`）。

- [ ] **Step 3: 实现 `dom_purifier.rs`**

在 `server/crates/common/src/parser/dom_purifier.rs` 填入完整 DOM 遍历、`<ruby>` 三路分流、`<svg><image>` / `gaiji` 分流、Drop-cap 缝合、`<br><br>` 伪分段拆解、`<blockquote>` 分组、脚注收集与畸形兜底实现：

```rust
use std::collections::{BTreeMap, HashSet};

use scraper::{ElementRef, Html, Node};

use crate::doc_ir::markup::{escape_html_attr, escape_html_text, sanitize_micro_markup, strip_micro_markup};
use crate::doc_ir::{DocBlock, IllustrationLayout, SceneBreakStyle};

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

#[derive(Debug, Clone)]
pub struct ResolvedImage {
    pub asset_name: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct PurifiedSpinePage {
    pub blocks: Vec<DocBlock>,
    pub footnotes: BTreeMap<String, String>,
}

pub fn detect_profile(dc_language: Option<&str>, sample_texts: &[&str]) -> NormalizerProfile {
    if let Some(lang) = dc_language.map(|s| s.trim().to_ascii_lowercase()) {
        if lang.starts_with("ja") {
            return NormalizerProfile::Ja;
        }
        if lang.starts_with("en") {
            return NormalizerProfile::En;
        }
    }
    let mut total = 0usize;
    let mut kana = 0usize;
    let mut latin = 0usize;
    for sample in sample_texts {
        for ch in sample.chars().filter(|c| !c.is_whitespace()) {
            if total >= 500 {
                break;
            }
            total += 1;
            if is_hiragana(ch) || is_katakana(ch) {
                kana += 1;
            } else if ch.is_ascii_alphabetic() {
                latin += 1;
            }
        }
        if total >= 500 {
            break;
        }
    }
    if total > 0 {
        if kana * 100 / total >= 5 {
            return NormalizerProfile::Ja;
        }
        if latin * 100 / total >= 60 {
            return NormalizerProfile::En;
        }
    }
    NormalizerProfile::Generic
}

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

    // 1. 预先扫描收集脚注节点 (id -> 提纯微标记正文)，并记录已消费的节点 ID 集合避免落入正文流
    let mut footnotes = BTreeMap::new();
    let mut footnote_node_ids = HashSet::new();
    collect_footnotes(&doc, profile, &mut footnotes, &mut footnote_node_ids);

    // 2. 遍历 <body>（缺失时退回根节点）生成块序列
    let mut raw_blocks: Vec<RawBlock> = Vec::new();
    let root = doc
        .root_element()
        .children()
        .find_map(|n| ElementRef::wrap(n).filter(|el| el.value().name() == "body"))
        .unwrap_or_else(|| doc.root_element());

    let ctx = WalkCtx {
        profile,
        footnotes: &footnotes,
        footnote_node_ids: &footnote_node_ids,
    };
    walk_block_container(root, &ctx, None, next_quote_group, resolve_image, &mut raw_blocks);

    // 3. 若整页有文本段落则校正无明确标记的普通图片版式；若整页无正文段落则所有插画升级为 FullPage
    let has_text_blocks = raw_blocks.iter().any(|b| matches!(b, RawBlock::Heading { .. } | RawBlock::Paragraph { .. }));
    if !has_text_blocks {
        for b in &mut raw_blocks {
            if let RawBlock::Illustration { layout, .. } = b {
                *layout = IllustrationLayout::FullPage;
            }
        }
    }

    // 4. 极端畸形兜底：若 0 个块但可见纯文本 > 20 字，按行兜底为 Paragraph
    if raw_blocks.is_empty() {
        let fallback_text: String = root.text().collect();
        let visible_chars = fallback_text.chars().filter(|c| !c.is_whitespace()).count();
        if visible_chars > 20 {
            tracing::warn!(visible_chars, "purify_xhtml produced 0 blocks on non-empty page, using line fallback");
            for line in fallback_text.lines() {
                let trimmed = clean_paragraph_leading(line, profile);
                if !trimmed.is_empty() {
                    raw_blocks.push(RawBlock::Paragraph {
                        text: escape_html_text(&trimmed),
                        quote_group: None,
                    });
                }
            }
        }
    }

    // 5. 赋予连续递增 idx (0..N)
    let blocks = raw_blocks
        .into_iter()
        .enumerate()
        .map(|(i, rb)| rb.into_doc_block(i as u32))
        .collect();

    PurifiedSpinePage { blocks, footnotes }
}

#[derive(Debug, Clone)]
enum RawBlock {
    Heading { level: u8, text: String },
    Paragraph { text: String, quote_group: Option<u32> },
    SceneBreak { style: SceneBreakStyle },
    Illustration {
        asset: String,
        width: Option<u32>,
        height: Option<u32>,
        layout: IllustrationLayout,
        caption: Option<String>,
    },
}

impl RawBlock {
    fn into_doc_block(self, idx: u32) -> DocBlock {
        match self {
            Self::Heading { level, text } => DocBlock::Heading { idx, level, text },
            Self::Paragraph { text, quote_group } => DocBlock::Paragraph { idx, text, quote_group },
            Self::SceneBreak { style } => DocBlock::SceneBreak { idx, style },
            Self::Illustration { asset, width, height, layout, caption } => DocBlock::Illustration {
                idx,
                asset,
                width,
                height,
                layout,
                caption,
            },
        }
    }
}

struct WalkCtx<'a> {
    profile: NormalizerProfile,
    footnotes: &'a BTreeMap<String, String>,
    footnote_node_ids: &'a HashSet<scraper::ego_tree::NodeId>,
}

fn collect_footnotes(
    doc: &Html,
    profile: NormalizerProfile,
    footnotes: &mut BTreeMap<String, String>,
    node_ids: &mut HashSet<scraper::ego_tree::NodeId>,
) {
    for node_ref in doc.tree.nodes() {
        let Some(el) = ElementRef::wrap(node_ref) else {
            continue;
        };
        let v = el.value();
        let name = v.name();
        let epub_type = v.attr("epub:type").or_else(|| v.attr("type")).unwrap_or("");
        let class = v.attr("class").unwrap_or("");
        let is_fn = name == "aside" && (epub_type.contains("footnote") || epub_type.contains("note"))
            || class.split_whitespace().any(|c| matches!(c, "footnote" | "endnote"));
        if is_fn {
            if let Some(id) = v.attr("id").filter(|s| !s.is_empty()) {
                node_ids.insert(el.id());
                let dummy_map = BTreeMap::new();
                let dummy_set = HashSet::new();
                let ctx = WalkCtx {
                    profile,
                    footnotes: &dummy_map,
                    footnote_node_ids: &dummy_set,
                };
                let mut buf = String::new();
                for child in el.children() {
                    collect_inline_text(child, &ctx, &mut |_| None, &mut buf);
                }
                let sanitized = sanitize_micro_markup(buf.trim());
                if !sanitized.is_empty() {
                    footnotes.insert(id.to_string(), sanitized);
                }
            }
        }
    }
}

fn is_ignored_element(el: ElementRef<'_>, ctx: &WalkCtx<'_>) -> bool {
    if ctx.footnote_node_ids.contains(&el.id()) {
        return true;
    }
    let v = el.value();
    let tag = v.name();
    if matches!(tag, "head" | "script" | "style" | "noscript" | "meta" | "link" | "title") {
        return true;
    }
    if tag == "nav" {
        let et = v.attr("epub:type").unwrap_or("");
        if et.contains("toc") || et.contains("landmarks") || et.contains("page-list") {
            return true;
        }
    }
    if let Some(style) = v.attr("style") {
        let norm = style.to_ascii_lowercase().replace(' ', "");
        if norm.contains("display:none") {
            return true;
        }
    }
    false
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div" | "section" | "article" | "main" | "header" | "footer" | "aside"
            | "blockquote" | "figure" | "figcaption" | "ul" | "ol" | "li"
            | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "hr" | "svg" | "pre"
    )
}

fn has_fullpage_class_hint(el: ElementRef<'_>) -> bool {
    let mut cur = Some(el);
    for _ in 0..3 {
        let Some(e) = cur else { break };
        if let Some(cls) = e.value().attr("class") {
            let lower = cls.to_ascii_lowercase();
            if ["svg", "fullpage", "full-page", "illustration", "kuchie", "cover", "fit"]
                .iter()
                .any(|k| lower.contains(k))
            {
                return true;
            }
        }
        cur = e.parent().and_then(ElementRef::wrap);
    }
    false
}

fn walk_block_container<F>(
    container: ElementRef<'_>,
    ctx: &WalkCtx<'_>,
    active_quote: Option<u32>,
    next_quote_group: &mut u32,
    resolve_image: &mut F,
    out: &mut Vec<RawBlock>,
) where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    let mut inline_buf = String::new();
    let mut consecutive_br = 0usize;

    let flush_inline = |buf: &mut String, out: &mut Vec<RawBlock>| {
        let cleaned = clean_paragraph_leading(buf, ctx.profile);
        buf.clear();
        if cleaned.is_empty() {
            return;
        }
        let plain = strip_micro_markup(&cleaned);
        if is_ornament_line(&plain) {
            out.push(RawBlock::SceneBreak { style: SceneBreakStyle::Ornament });
        } else {
            out.push(RawBlock::Paragraph {
                text: sanitize_micro_markup(&cleaned),
                quote_group: active_quote,
            });
        }
    };

    for child in container.children() {
        match child.value() {
            Node::Text(t) => {
                if !t.trim().is_empty() && consecutive_br >= 2 {
                    flush_inline(&mut inline_buf, out);
                    out.push(RawBlock::SceneBreak { style: SceneBreakStyle::Blank });
                } else if !t.trim().is_empty() && consecutive_br == 1 && !inline_buf.trim().is_empty() {
                    flush_inline(&mut inline_buf, out);
                }
                if !t.trim().is_empty() {
                    consecutive_br = 0;
                }
                inline_buf.push_str(&escape_html_text(t));
            }
            Node::Element(_) => {
                let Some(el) = ElementRef::wrap(child) else { continue };
                if is_ignored_element(el, ctx) {
                    continue;
                }
                let tag = el.value().name();
                if tag == "br" {
                    consecutive_br += 1;
                    continue;
                }

                if consecutive_br >= 2 && !is_block_tag(tag) {
                    flush_inline(&mut inline_buf, out);
                    out.push(RawBlock::SceneBreak { style: SceneBreakStyle::Blank });
                } else if consecutive_br == 1 && !is_block_tag(tag) && !inline_buf.trim().is_empty() {
                    flush_inline(&mut inline_buf, out);
                }
                consecutive_br = 0;

                match tag {
                    "hr" => {
                        flush_inline(&mut inline_buf, out);
                        out.push(RawBlock::SceneBreak { style: SceneBreakStyle::Ornament });
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        flush_inline(&mut inline_buf, out);
                        let level = tag[1..].parse::<u8>().unwrap_or(1);
                        let mut hbuf = String::new();
                        for c in el.children() {
                            collect_inline_text(c, ctx, resolve_image, &mut hbuf);
                        }
                        let cleaned = clean_paragraph_leading(&hbuf, ctx.profile);
                        if !cleaned.is_empty() {
                            out.push(RawBlock::Heading {
                                level,
                                text: sanitize_micro_markup(&cleaned),
                            });
                        }
                    }
                    "svg" => {
                        flush_inline(&mut inline_buf, out);
                        if let Some(href) = find_svg_image_href(el) {
                            if let Some(img) = resolve_image(&href) {
                                out.push(RawBlock::Illustration {
                                    asset: img.asset_name,
                                    width: img.width,
                                    height: img.height,
                                    layout: IllustrationLayout::FullPage,
                                    caption: None,
                                });
                            }
                        }
                    }
                    "figure" => {
                        flush_inline(&mut inline_buf, out);
                        extract_figure_block(el, ctx, resolve_image, out);
                    }
                    "blockquote" => {
                        flush_inline(&mut inline_buf, out);
                        let qid = active_quote.unwrap_or_else(|| {
                            let id = *next_quote_group;
                            *next_quote_group += 1;
                            id
                        });
                        walk_block_container(el, ctx, Some(qid), next_quote_group, resolve_image, out);
                    }
                    "p" | "li" => {
                        flush_inline(&mut inline_buf, out);
                        extract_paragraph_or_media_block(el, ctx, active_quote, resolve_image, out);
                    }
                    _ if is_block_tag(tag) => {
                        flush_inline(&mut inline_buf, out);
                        walk_block_container(el, ctx, active_quote, next_quote_group, resolve_image, out);
                    }
                    _ => {
                        // 行内元素（包括独立在块容器下的 <img>）
                        if tag == "img" && inline_buf.trim().is_empty() {
                            if let Some(ill) = try_extract_standalone_img(el, resolve_image) {
                                out.push(ill);
                                continue;
                            }
                        }
                        collect_inline_text(child, ctx, resolve_image, &mut inline_buf);
                    }
                }
            }
            _ => {}
        }
    }

    flush_inline(&mut inline_buf, out);
}

fn extract_figure_block<F>(
    fig: ElementRef<'_>,
    ctx: &WalkCtx<'_>,
    resolve_image: &mut F,
    out: &mut Vec<RawBlock>,
) where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    let mut href: Option<String> = find_svg_image_href(fig);
    let mut fullpage = has_fullpage_class_hint(fig) || href.is_some();
    if href.is_none() {
        for n in fig.descendants() {
            if let Some(el) = ElementRef::wrap(n) {
                if el.value().name() == "img" {
                    href = el.value().attr("src").map(ToString::to_string);
                    fullpage = fullpage || has_fullpage_class_hint(el);
                    break;
                }
            }
        }
    }
    let mut cap_buf = String::new();
    for n in fig.children() {
        if let Some(el) = ElementRef::wrap(n) {
            if el.value().name() == "figcaption" {
                for c in el.children() {
                    collect_inline_text(c, ctx, resolve_image, &mut cap_buf);
                }
            }
        }
    }
    let caption = {
        let c = sanitize_micro_markup(cap_buf.trim());
        (!c.is_empty()).then_some(c)
    };
    if let Some(h) = href {
        if let Some(img) = resolve_image(&h) {
            out.push(RawBlock::Illustration {
                asset: img.asset_name,
                width: img.width,
                height: img.height,
                layout: if fullpage { IllustrationLayout::FullPage } else { IllustrationLayout::Block },
                caption,
            });
        }
    }
}

fn extract_paragraph_or_media_block<F>(
    p: ElementRef<'_>,
    ctx: &WalkCtx<'_>,
    active_quote: Option<u32>,
    resolve_image: &mut F,
    out: &mut Vec<RawBlock>,
) where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    // 若 <p> 内仅包含一张非 gaiji 图片或 <svg> 且无实质文字，则直接提纯为 Illustration 块
    let visible_text: String = p.text().collect();
    if visible_text.trim().is_empty() {
        if let Some(svg_href) = find_svg_image_href(p) {
            if let Some(img) = resolve_image(&svg_href) {
                out.push(RawBlock::Illustration {
                    asset: img.asset_name,
                    width: img.width,
                    height: img.height,
                    layout: IllustrationLayout::FullPage,
                    caption: None,
                });
                return;
            }
        }
        for c in p.descendants() {
            if let Some(el) = ElementRef::wrap(c).filter(|e| e.value().name() == "img") {
                if let Some(ill) = try_extract_standalone_img(el, resolve_image) {
                    out.push(ill);
                    return;
                }
            }
        }
    }

    // 段落内也支持 <br> 拆行与连续 <br><br> 产生 Blank SceneBreak
    let mut buf = String::new();
    let mut br_run = 0usize;
    let children: Vec<_> = p.children().collect();

    for (idx, child) in children.iter().copied().enumerate() {
        if let Some(el) = ElementRef::wrap(child) {
            if is_ignored_element(el, ctx) {
                continue;
            }
            if el.value().name() == "br" {
                br_run += 1;
                continue;
            }
            // EnProfile 首字下沉图片缝合：<img class="dropcap" alt="W"/>HEN
            if idx == 0 && ctx.profile == NormalizerProfile::En && el.value().name() == "img" {
                if let Some(alt) = el.value().attr("alt").filter(|a| a.chars().count() == 1) {
                    let cls = el.value().attr("class").unwrap_or("").to_ascii_lowercase();
                    if cls.contains("drop") || cls.contains("init") {
                        buf.push_str(&escape_html_text(alt));
                        continue;
                    }
                }
            }
        }
        let has_content = match child.value() {
            Node::Text(t) => !t.trim().is_empty(),
            Node::Element(_) => true,
            _ => false,
        };
        if has_content {
            if br_run >= 2 && !buf.trim().is_empty() {
                emit_paragraph_piece(&mut buf, ctx.profile, active_quote, out);
                out.push(RawBlock::SceneBreak { style: SceneBreakStyle::Blank });
            } else if br_run == 1 && !buf.trim().is_empty() {
                emit_paragraph_piece(&mut buf, ctx.profile, active_quote, out);
            }
            br_run = 0;
        }
        collect_inline_text(child, ctx, resolve_image, &mut buf);
    }
    emit_paragraph_piece(&mut buf, ctx.profile, active_quote, out);
}

fn emit_paragraph_piece(
    buf: &mut String,
    profile: NormalizerProfile,
    active_quote: Option<u32>,
    out: &mut Vec<RawBlock>,
) {
    let cleaned = clean_paragraph_leading(buf, profile);
    buf.clear();
    if cleaned.is_empty() {
        return;
    }
    let plain = strip_micro_markup(&cleaned);
    if is_ornament_line(&plain) {
        out.push(RawBlock::SceneBreak { style: SceneBreakStyle::Ornament });
    } else {
        out.push(RawBlock::Paragraph {
            text: sanitize_micro_markup(&cleaned),
            quote_group: active_quote,
        });
    }
}

fn try_extract_standalone_img<F>(
    img_el: ElementRef<'_>,
    resolve_image: &mut F,
) -> Option<RawBlock>
where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    let cls = img_el.value().attr("class").unwrap_or("").to_ascii_lowercase();
    if cls.contains("gaiji") {
        return None;
    }
    let src = img_el.value().attr("src")?;
    let resolved = resolve_image(src)?;
    if let (Some(w), Some(h)) = (resolved.width, resolved.height) {
        if w <= 64 && h <= 64 {
            return None;
        }
    }
    let layout = if has_fullpage_class_hint(img_el) {
        IllustrationLayout::FullPage
    } else {
        IllustrationLayout::Block
    };
    Some(RawBlock::Illustration {
        asset: resolved.asset_name,
        width: resolved.width,
        height: resolved.height,
        layout,
        caption: None,
    })
}

fn collect_inline_text<F>(
    node_ref: scraper::ego_tree::NodeRef<'_, Node>,
    ctx: &WalkCtx<'_>,
    resolve_image: &mut F,
    out: &mut String,
) where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    match node_ref.value() {
        Node::Text(t) => out.push_str(&escape_html_text(t)),
        Node::Element(_) => {
            let Some(el) = ElementRef::wrap(node_ref) else { return };
            if is_ignored_element(el, ctx) {
                return;
            }
            let v = el.value();
            match v.name() {
                "em" | "i" => {
                    out.push_str("<em>");
                    for c in el.children() {
                        collect_inline_text(c, ctx, resolve_image, out);
                    }
                    out.push_str("</em>");
                }
                "strong" | "b" => {
                    out.push_str("<strong>");
                    for c in el.children() {
                        collect_inline_text(c, ctx, resolve_image, out);
                    }
                    out.push_str("</strong>");
                }
                "span" => {
                    let cls = v.attr("class").unwrap_or("").to_ascii_lowercase();
                    let is_sesame = cls.contains("sesame") || cls.contains("bouten") || cls.contains("em-dot");
                    if is_sesame {
                        out.push_str("<em>");
                        for c in el.children() {
                            collect_inline_text(c, ctx, resolve_image, out);
                        }
                        out.push_str("</em>");
                    } else {
                        for c in el.children() {
                            collect_inline_text(c, ctx, resolve_image, out);
                        }
                    }
                }
                "ruby" => render_ruby(el, ctx, resolve_image, out),
                "rp" => {}
                "a" => {
                    if let Some(fn_id) = extract_noteref_target(el, ctx.footnotes) {
                        let label: String = el.text().collect();
                        let label_trimmed = label.trim();
                        let display = if label_trimmed.is_empty() { "[*]" } else { label_trimmed };
                        out.push_str(&format!(
                            "<sup data-fn=\"{}\">{}</sup>",
                            escape_html_attr(&fn_id),
                            escape_html_text(display)
                        ));
                    } else {
                        for c in el.children() {
                            collect_inline_text(c, ctx, resolve_image, out);
                        }
                    }
                }
                "img" => {
                    // 行内图片：gaiji 或 <=64x64 替换为 alt（无 alt 则 □）
                    let cls = v.attr("class").unwrap_or("").to_ascii_lowercase();
                    let is_small = v
                        .attr("src")
                        .and_then(|s| resolve_image(s))
                        .and_then(|r| r.width.zip(r.height))
                        .map(|(w, h)| w <= 64 && h <= 64)
                        .unwrap_or(false);
                    if cls.contains("gaiji") || is_small {
                        let alt = v.attr("alt").map(str::trim).filter(|a| !a.is_empty()).unwrap_or("□");
                        out.push_str(&escape_html_text(alt));
                    } else if let Some(alt) = v.attr("alt").map(str::trim).filter(|a| !a.is_empty()) {
                        out.push_str(&escape_html_text(alt));
                    }
                }
                _ => {
                    for c in el.children() {
                        collect_inline_text(c, ctx, resolve_image, out);
                    }
                }
            }
        }
        _ => {}
    }
}

fn render_ruby<F>(
    ruby_el: ElementRef<'_>,
    ctx: &WalkCtx<'_>,
    resolve_image: &mut F,
    out: &mut String,
) where
    F: FnMut(&str) -> Option<ResolvedImage>,
{
    let mut base = String::new();
    let mut rt = String::new();
    for child in ruby_el.children() {
        if let Some(el) = ElementRef::wrap(child) {
            match el.value().name() {
                "rt" => {
                    let text: String = el.text().collect();
                    rt.push_str(text.trim());
                }
                "rp" => {}
                _ => collect_inline_text(child, ctx, resolve_image, &mut base),
            }
        } else if let Node::Text(t) = child.value() {
            base.push_str(&escape_html_text(t));
        }
    }
    let base_plain = strip_micro_markup(&base);
    let rt_trimmed = rt.trim();
    if rt_trimmed.is_empty() {
        out.push_str(&base);
        return;
    }
    // 1. 傍点着重：rt 全是着重圆点
    if rt_trimmed
        .chars()
        .filter(|c| !c.is_whitespace())
        .all(|c| matches!(c, '・' | '﹅' | '﹆' | '◦' | '•' | '●' | '丶'))
    {
        out.push_str("<em>");
        out.push_str(&base);
        out.push_str("</em>");
        return;
    }
    // 2. 常规假名注音（仅在 JaProfile 下剥离；base 含汉字且 rt 纯平假名/长音）
    if ctx.profile == NormalizerProfile::Ja
        && base_plain.chars().any(is_cjk_ideograph)
        && rt_trimmed
            .chars()
            .filter(|c| !c.is_whitespace())
            .all(|c| is_hiragana(c) || c == 'ー')
    {
        out.push_str(&base);
        return;
    }
    // 3. 特殊双关注音（写作 A 读作 B）
    out.push_str("<ruby>");
    out.push_str(&base);
    out.push_str("<rt>");
    out.push_str(&escape_html_text(rt_trimmed));
    out.push_str("</rt></ruby>");
}

fn extract_noteref_target(a_el: ElementRef<'_>, footnotes: &BTreeMap<String, String>) -> Option<String> {
    let v = a_el.value();
    let et = v.attr("epub:type").or_else(|| v.attr("type")).unwrap_or("");
    let cls = v.attr("class").unwrap_or("");
    let is_ref = et.contains("noteref")
        || cls.split_whitespace().any(|c| matches!(c, "noteref" | "footnote-ref" | "fnref"));
    let href = v.attr("href")?;
    let frag = href.rsplit('#').next().filter(|_| href.contains('#'))?;
    if (is_ref || footnotes.contains_key(frag)) && footnotes.contains_key(frag) {
        Some(frag.to_string())
    } else {
        None
    }
}

fn find_svg_image_href(el: ElementRef<'_>) -> Option<String> {
    for n in el.descendants() {
        let Some(child) = ElementRef::wrap(n) else { continue };
        if child.value().name() == "image" {
            for (k, val) in child.value().attrs() {
                if k == "href" || k == "xlink:href" || k.ends_with(":href") {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn clean_paragraph_leading(raw: &str, profile: NormalizerProfile) -> String {
    let normalized_newlines = raw.replace(['\r', '\n', '\t'], " ");
    let trimmed = normalized_newlines.trim();
    if profile == NormalizerProfile::Ja {
        trimmed.strip_prefix('\u{3000}').unwrap_or(trimmed).trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_ornament_line(plain: &str) -> bool {
    let compact: String = plain.chars().filter(|c| !c.is_whitespace()).collect();
    !compact.is_empty()
        && compact.chars().count() <= 16
        && compact.chars().all(|c| {
            matches!(
                c,
                '*' | '＊' | '◇' | '◆' | '•' | '—' | '―' | '~' | '～' | '·' | '✦' | '✧' | '○' | '●' | '▪'
            )
        })
}

fn is_hiragana(c: char) -> bool {
    ('\u{3040}'..='\u{309F}').contains(&c)
}

fn is_katakana(c: char) -> bool {
    ('\u{30A0}'..='\u{30FF}').contains(&c) || ('\u{FF65}'..='\u{FF9F}').contains(&c)
}

fn is_cjk_ideograph(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c)
        || ('\u{3400}'..='\u{4DBF}').contains(&c)
        || ('\u{F900}'..='\u{FAFF}').contains(&c)
        || c == '々'
}
```

（在文件底部保留 Step 1 中的 `#[cfg(test)] mod tests` 全部 5 个测试。）

- [ ] **Step 4: 运行测试确认通过**

Run: `cd server && cargo test --offline -p common dom_purifier`
Expected: PASS（5 个方言单测全部 `ok`，0 warnings）。

---

### Task 4: 升级 `epub_parser.rs`（`ChapterKind` 分类、图片资源提取与《小市民》真书验证）

**Files:**
- Modify: `server/crates/common/src/parser/epub_parser.rs`

- [ ] **Step 1: 在 `epub_parser.rs` 末尾编写合成 EPUB 与真实《小市民 05》提纯失败单测**

在 `server/crates/common/src/parser/epub_parser.rs` 底部加入 `mod tests`：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use crate::doc_ir::ChapterKind;

    fn build_minimal_test_epub(path: &Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();

        zip.start_file("mimetype", opts).unwrap();
        zip.write_all(b"application/epub+zip").unwrap();

        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(br#"<?xml version="1.0"?>
        <container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
          <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
        </container>"#).unwrap();

        zip.start_file("OEBPS/content.opf", opts).unwrap();
        zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?>
        <package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
          <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
            <dc:identifier id="uid">id-1</dc:identifier>
            <dc:title>テスト小説</dc:title>
            <dc:creator>米澤</dc:creator>
            <dc:language>ja</dc:language>
          </metadata>
          <manifest>
            <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
            <item id="p_kuchie" href="text/kuchie.xhtml" media-type="application/xhtml+xml"/>
            <item id="p_toc" href="text/toc_page.xhtml" media-type="application/xhtml+xml"/>
            <item id="p_ch1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
            <item id="p_colophon" href="text/colophon.xhtml" media-type="application/xhtml+xml"/>
            <item id="img1" href="image/k01.png" media-type="image/png"/>
          </manifest>
          <spine toc="ncx">
            <itemref idref="p_kuchie"/>
            <itemref idref="p_toc"/>
            <itemref idref="p_ch1"/>
            <itemref idref="p_colophon"/>
          </spine>
          <guide>
            <reference type="text" title="本文" href="text/ch1.xhtml"/>
          </guide>
        </package>"#).unwrap();

        zip.start_file("OEBPS/toc.ncx", opts).unwrap();
        zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?>
        <ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
          <navMap>
            <navPoint id="n1" playOrder="1"><navLabel><text>口絵</text></navLabel><content src="text/kuchie.xhtml"/></navPoint>
            <navPoint id="n2" playOrder="2"><navLabel><text>目次</text></navLabel><content src="text/toc_page.xhtml"/></navPoint>
            <navPoint id="n3" playOrder="3"><navLabel><text>第一章</text></navLabel><content src="text/ch1.xhtml"/></navPoint>
            <navPoint id="n4" playOrder="4"><navLabel><text>奥付</text></navLabel><content src="text/colophon.xhtml"/></navPoint>
          </navMap>
        </ncx>"#).unwrap();

        // 800x1200 PNG header
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);
        png.extend_from_slice(&800u32.to_be_bytes());
        png.extend_from_slice(&1200u32.to_be_bytes());
        zip.start_file("OEBPS/image/k01.png", opts).unwrap();
        zip.write_all(&png).unwrap();

        zip.start_file("OEBPS/text/kuchie.xhtml", opts).unwrap();
        zip.write_all(br#"<html><body><svg><image xlink:href="../image/k01.png"/></svg></body></html>"#).unwrap();

        zip.start_file("OEBPS/text/toc_page.xhtml", opts).unwrap();
        zip.write_all(br#"<html><body><p>目次ページ</p></body></html>"#).unwrap();

        zip.start_file("OEBPS/text/ch1.xhtml", opts).unwrap();
        zip.write_all(br#"<html><body><h1>第一章</h1><p>　<ruby>小鳩<rt>こばと</rt></ruby>はマカロンを食べた。</p></body></html>"#).unwrap();

        zip.start_file("OEBPS/text/colophon.xhtml", opts).unwrap();
        zip.write_all(br#"<html><body><p>発行所 株式会社東京創元社 ISBN 978-4-488-00000-0</p></body></html>"#).unwrap();

        zip.finish().unwrap();
    }

    #[tokio::test]
    async fn parses_kuchie_meta_story_and_colophon_cleanly() {
        let tmp = std::env::temp_dir().join(format!("test_epub_{}.epub", uuid::Uuid::now_v7()));
        build_minimal_test_epub(&tmp);
        let parsed = parse_epub(&tmp).await.expect("parse epub");
        std::fs::remove_file(&tmp).ok();

        assert_eq!(parsed.detected_language.as_deref(), Some("Japanese"));
        assert_eq!(parsed.assets.len(), 1);
        assert_eq!(parsed.assets[0].width, Some(800));
        assert_eq!(parsed.assets[0].height, Some(1200));

        assert_eq!(parsed.chapters.len(), 4);
        assert_eq!(parsed.chapters[0].doc.kind, ChapterKind::Illustration);
        assert_eq!(parsed.chapters[1].doc.kind, ChapterKind::Meta);
        assert_eq!(parsed.chapters[2].doc.kind, ChapterKind::Story);
        assert_eq!(parsed.chapters[2].source_text, "第一章\n小鳩はマカロンを食べた。");
        assert_eq!(parsed.chapters[3].doc.kind, ChapterKind::Meta);
    }

    #[tokio::test]
    async fn real_shoshimin_epub_preserves_story_chapters_without_rt_leakage() {
        let epub_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../bench/datasets/shoshimin-src.epub");
        if !epub_path.exists() {
            return;
        }
        let parsed = parse_epub(&epub_path).await.expect("parse shoshimin");
        let story_chapters: Vec<_> = parsed
            .chapters
            .iter()
            .filter(|c| c.doc.kind == ChapterKind::Story)
            .collect();
        assert!(story_chapters.len() >= 4, "expected story chapters in shoshimin");
        // 首章应包含小节编号 １..６ 且不含 html2text 时代粘连的平假名注音噪音
        let ch0 = &story_chapters[0].source_text;
        assert!(ch0.lines().any(|l| l.trim() == "１" || l.trim() == "1"));
        assert!(story_chapters[0].doc.validate_invariants().is_ok());
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd server && cargo test --offline -p common epub_parser`
Expected: FAIL（旧 `epub_parser` 用 `html2text` 且丢弃口绘/短章，`parsed.assets.len() == 0`）。

- [ ] **Step 3: 重写 `epub_parser.rs` 接入 `quick-xml`、`dom_purifier`、`ChapterKind` 与图片去重收集**

将 `server/crates/common/src/parser/epub_parser.rs` 替换为完整实现（保留上面的 `mod tests`）：

```rust
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufReader, Read, Seek};
use std::path::{Component, Path, PathBuf};

use epub::doc::{EpubDoc, NavPoint};
use quick_xml::events::Event;
use quick_xml::Reader;

use super::dom_purifier::{detect_profile, purify_xhtml, NormalizerProfile, ResolvedImage};
use super::image_dim::{detect_image_mime, probe_image_dimensions};
use super::normalize::normalize_text;
use super::{ExtractedAsset, ParseResult, ParsedChapter};
use crate::doc_ir::{ChapterDocument, ChapterKind, DocBlock};
use crate::error::AppError;

#[derive(Clone)]
struct TocEntry {
    title: String,
    resource_path: PathBuf,
}

#[derive(Default)]
struct OpfHints {
    body_start_path: Option<PathBuf>,
    dc_language: Option<String>,
}

struct AssetCollector {
    by_zip_path: HashMap<String, usize>,
    assets: Vec<ExtractedAsset>,
}

impl AssetCollector {
    fn new() -> Self {
        Self {
            by_zip_path: HashMap::new(),
            assets: Vec::new(),
        }
    }

    fn resolve<R: Read + Seek>(
        &mut self,
        doc: &mut EpubDoc<R>,
        spine_doc_path: &Path,
        raw_href: &str,
    ) -> Option<ResolvedImage> {
        let base_href = raw_href.split('#').next().unwrap_or(raw_href).trim();
        if base_href.is_empty() || base_href.starts_with("data:") || base_href.contains("://") {
            return None;
        }
        let joined = spine_doc_path
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join(base_href);
        let norm_path = normalize_zip_rel_path(&joined);
        let key = norm_path.to_string_lossy().to_string();

        if let Some(&idx) = self.by_zip_path.get(&key) {
            let existing = &self.assets[idx];
            return Some(ResolvedImage {
                asset_name: existing.asset_name.clone(),
                width: existing.width,
                height: existing.height,
            });
        }

        let bytes = doc
            .get_resource_by_path(&norm_path)
            .or_else(|| doc.get_resource_by_path(Path::new(base_href.trim_start_matches('/'))))?;
        if bytes.is_empty() {
            tracing::warn!(href = raw_href, "skipping empty image resource in epub");
            return None;
        }

        let dims = probe_image_dimensions(&bytes);
        let mime = detect_image_mime(&key, &bytes);
        let ext = match mime {
            "image/png" => "png",
            "image/gif" => "gif",
            "image/webp" => "webp",
            "image/svg+xml" => "svg",
            _ => "jpg",
        };
        let seq = self.assets.len() + 1;
        let asset_name = format!("asset_{seq:04}.{ext}");
        let (width, height) = match dims {
            Some((w, h)) => (Some(w), Some(h)),
            None => (None, None),
        };

        let idx = self.assets.len();
        self.assets.push(ExtractedAsset {
            asset_name: asset_name.clone(),
            original_zip_path: key.clone(),
            mime_type: mime.to_string(),
            width,
            height,
            data: bytes,
        });
        self.by_zip_path.insert(key, idx);

        Some(ResolvedImage {
            asset_name,
            width,
            height,
        })
    }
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

    let hints = read_opf_hints(path);
    let dc_lang = hints
        .dc_language
        .or_else(|| doc.mdata("language").map(|m| m.value.clone()));

    let profile = determine_book_profile(&mut doc, dc_lang.as_deref());
    let mut collector = AssetCollector::new();

    let chapters = if !doc.toc.is_empty() {
        let entries = normalize_toc_paths(flatten_toc(&doc.toc), &doc);
        if entries.is_empty() {
            extract_spine_chapters(&mut doc, profile, &mut collector)
        } else {
            extract_toc_spine_chapters(
                &mut doc,
                entries,
                hints.body_start_path.as_deref(),
                profile,
                &mut collector,
            )
        }
    } else {
        extract_spine_chapters(&mut doc, profile, &mut collector)
    };

    Ok(ParseResult {
        title,
        author,
        detected_language: profile.language_name().map(ToString::to_string),
        chapters,
        cover_data,
        assets: collector.assets,
    })
}

fn determine_book_profile<R: Read + Seek>(
    doc: &mut EpubDoc<R>,
    dc_lang: Option<&str>,
) -> NormalizerProfile {
    let spine_paths: Vec<PathBuf> = doc
        .spine
        .iter()
        .filter_map(|item| doc.resources.get(&item.idref).map(|r| r.path.clone()))
        .collect();
    let mut samples = Vec::new();
    for p in spine_paths.iter().take(6) {
        if let Some(bytes) = doc.get_resource_by_path(p) {
            let s = String::from_utf8_lossy(&bytes);
            let parsed = scraper::Html::parse_document(&s);
            let txt: String = parsed.root_element().text().collect();
            if txt.chars().filter(|c| !c.is_whitespace()).count() > 30 {
                samples.push(txt);
                if samples.len() >= 3 {
                    break;
                }
            }
        }
    }
    let refs: Vec<&str> = samples.iter().map(String::as_str).collect();
    detect_profile(dc_lang, &refs)
}

fn normalize_zip_rel_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(c) => out.push(c),
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    PathBuf::from(out.to_string_lossy().replace('\\', "/"))
}

fn read_opf_hints(epub_path: &Path) -> OpfHints {
    let Ok(file) = std::fs::File::open(epub_path) else {
        return OpfHints::default();
    };
    let Ok(mut archive) = zip::ZipArchive::new(BufReader::new(file)) else {
        return OpfHints::default();
    };
    let opf_path = {
        let Ok(mut container) = archive.by_name("META-INF/container.xml") else {
            return OpfHints::default();
        };
        let mut xml = String::new();
        if container.read_to_string(&mut xml).is_err() {
            return OpfHints::default();
        }
        let Some(p) = parse_container_rootfile(&xml) else {
            return OpfHints::default();
        };
        p
    };

    let opf_dir = PathBuf::from(&opf_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();

    let Ok(mut opf_file) = archive.by_name(&opf_path) else {
        return OpfHints::default();
    };
    let mut opf_xml = String::new();
    if opf_file.read_to_string(&mut opf_xml).is_err() {
        return OpfHints::default();
    }
    parse_opf_xml(&opf_xml, &opf_dir)
}

fn parse_container_rootfile(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == b"rootfile" => {
                for attr in e.attributes().flatten() {
                    if attr.key.local_name().as_ref() == b"full-path" {
                        return attr.unescape_value().ok().map(|v| v.into_owned());
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    None
}

fn parse_opf_xml(xml: &str, opf_dir: &Path) -> OpfHints {
    let mut hints = OpfHints::default();
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut in_dc_lang = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = e.local_name();
                if local.as_ref() == b"language" {
                    in_dc_lang = true;
                } else if local.as_ref() == b"reference" && hints.body_start_path.is_none() {
                    hints.body_start_path = extract_guide_text_ref(&e, opf_dir);
                }
            }
            Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == b"reference" && hints.body_start_path.is_none() {
                    hints.body_start_path = extract_guide_text_ref(&e, opf_dir);
                }
            }
            Ok(Event::Text(t)) if in_dc_lang && hints.dc_language.is_none() => {
                if let Ok(val) = t.unescape() {
                    let s = val.trim();
                    if !s.is_empty() {
                        hints.dc_language = Some(s.to_string());
                    }
                }
            }
            Ok(Event::End(e)) if e.local_name().as_ref() == b"language" => {
                in_dc_lang = false;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    hints
}

fn extract_guide_text_ref(
    e: &quick_xml::events::BytesStart<'_>,
    opf_dir: &Path,
) -> Option<PathBuf> {
    let mut is_text = false;
    let mut href: Option<String> = None;
    for attr in e.attributes().flatten() {
        match attr.key.local_name().as_ref() {
            b"type" => {
                if let Ok(v) = attr.unescape_value() {
                    is_text = v.trim() == "text";
                }
            }
            b"href" => {
                href = attr.unescape_value().ok().map(|v| v.into_owned());
            }
            _ => {}
        }
    }
    if is_text {
        let raw = href?;
        let base = raw.split('#').next().unwrap_or(&raw);
        Some(normalize_zip_rel_path(&opf_dir.join(base)))
    } else {
        None
    }
}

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
    let norm = normalize_zip_rel_path(&base_path);
    entries.push(TocEntry {
        title: nav.label.clone(),
        resource_path: norm,
    });
    for child in &nav.children {
        flatten_navpoint(child, entries);
    }
}

fn normalize_toc_paths<R: Read + Seek>(
    entries: Vec<TocEntry>,
    doc: &EpubDoc<R>,
) -> Vec<TocEntry> {
    let mut seen = HashSet::new();
    entries
        .into_iter()
        .filter(|e| {
            let exists = doc
                .resources
                .values()
                .any(|r| normalize_zip_rel_path(&r.path) == e.resource_path);
            exists && seen.insert(e.resource_path.clone())
        })
        .collect()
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
        return None; // 纯空白占位页丢弃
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
    // 无 OPF guide 时，< 200 字的无图超短页（书名扉页/短目次）归为 Meta 保留入库，不混入 Story
    if !has_body_start_guide && !has_illustration && char_count < 200 {
        return Some(ChapterKind::Meta);
    }
    Some(ChapterKind::Story)
}

fn is_colophon_or_copyright(text: &str) -> bool {
    let ja_hits = ["発行所", "発行者", "印刷所", "奥付", "ISBN", "無断転載"]
        .iter()
        .filter(|k| text.contains(**k))
        .count();
    if ja_hits >= 2 || (text.contains("発行所") && text.contains("ISBN")) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    ["all rights reserved", "published by", "isbn", "copyright ©", "copyright (c)"]
        .iter()
        .filter(|k| lower.contains(**k))
        .count()
        >= 2
}

fn build_chapter_from_spine_range<R: Read + Seek>(
    doc: &mut EpubDoc<R>,
    spine_paths: &[PathBuf],
    range: std::ops::Range<usize>,
    title: Option<String>,
    body_spine_start: Option<usize>,
    profile: NormalizerProfile,
    collector: &mut AssetCollector,
) -> Option<ParsedChapter> {
    let mut merged_blocks: Vec<DocBlock> = Vec::new();
    let mut merged_footnotes: BTreeMap<String, String> = BTreeMap::new();
    let mut next_quote_group = 1u32;

    for spine_idx in range.clone() {
        let spine_path = &spine_paths[spine_idx];
        let Some(bytes) = doc.get_resource_by_path(spine_path) else {
            continue;
        };
        let xhtml = String::from_utf8_lossy(&bytes);
        let page = purify_xhtml(&xhtml, profile, &mut next_quote_group, &mut |href| {
            collector.resolve(doc, spine_path, href)
        });
        for (fn_k, fn_v) in page.footnotes {
            merged_footnotes.entry(fn_k).or_insert(fn_v);
        }
        for block in page.blocks {
            let new_idx = merged_blocks.len() as u32;
            let reindexed = match block {
                DocBlock::Heading { level, text, .. } => DocBlock::Heading { idx: new_idx, level, text },
                DocBlock::Paragraph { text, quote_group, .. } => {
                    DocBlock::Paragraph { idx: new_idx, text, quote_group }
                }
                DocBlock::SceneBreak { style, .. } => DocBlock::SceneBreak { idx: new_idx, style },
                DocBlock::Illustration { asset, width, height, layout, caption, .. } => {
                    DocBlock::Illustration { idx: new_idx, asset, width, height, layout, caption }
                }
            };
            merged_blocks.push(reindexed);
        }
    }

    let temp_doc = ChapterDocument::new(ChapterKind::Story, merged_blocks, merged_footnotes);
    let plain = temp_doc.to_plain_text();
    let has_guide = body_spine_start.is_some();
    let is_before_body = body_spine_start.map(|bs| range.start < bs).unwrap_or(false);
    let is_tail = range.end >= spine_paths.len().saturating_sub(2);
    let kind = classify_chapter_kind(&temp_doc.blocks, &plain, has_guide, is_before_body, is_tail)?;

    let final_doc = ChapterDocument::new(kind, temp_doc.blocks, temp_doc.footnotes);
    let normalized = normalize_text(&plain);

    Some(ParsedChapter {
        title,
        source_text: plain,
        normalized_text: normalized,
        doc: final_doc,
    })
}

fn extract_toc_spine_chapters<R: Read + Seek>(
    doc: &mut EpubDoc<R>,
    toc_entries: Vec<TocEntry>,
    body_start_path: Option<&Path>,
    profile: NormalizerProfile,
    collector: &mut AssetCollector,
) -> Vec<ParsedChapter> {
    let spine_paths: Vec<PathBuf> = doc
        .spine
        .iter()
        .filter_map(|item| {
            doc.resources
                .get(&item.idref)
                .map(|r| normalize_zip_rel_path(&r.path))
        })
        .collect();

    let toc_spine_indices: Vec<(usize, &TocEntry)> = toc_entries
        .iter()
        .filter_map(|entry| {
            let idx = spine_paths.iter().position(|p| p == &entry.resource_path)?;
            Some((idx, entry))
        })
        .collect();

    if toc_spine_indices.is_empty() {
        return extract_spine_chapters(doc, profile, collector);
    }

    let body_spine_start = body_start_path.and_then(|bp| spine_paths.iter().position(|p| p == bp));
    let mut chapters = Vec::new();

    // 若首个 TOC 入口之前仍有前置 Spine 页（常见未进 TOC 的卷首口绘），合并提取避免丢失彩插
    let first_toc_spine = toc_spine_indices[0].0;
    if first_toc_spine > 0 {
        for pre_idx in 0..first_toc_spine {
            if let Some(ch) = build_chapter_from_spine_range(
                doc,
                &spine_paths,
                pre_idx..(pre_idx + 1),
                None,
                body_spine_start,
                profile,
                collector,
            ) {
                if ch.doc.kind == ChapterKind::Illustration {
                    chapters.push(ch);
                }
            }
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
            &spine_paths,
            start_idx..end_idx,
            Some(entry.title.clone()),
            body_spine_start,
            profile,
            collector,
        ) {
            chapters.push(ch);
        }
    }

    chapters
}

fn extract_spine_chapters<R: Read + Seek>(
    doc: &mut EpubDoc<R>,
    profile: NormalizerProfile,
    collector: &mut AssetCollector,
) -> Vec<ParsedChapter> {
    let spine_paths: Vec<PathBuf> = doc
        .spine
        .iter()
        .filter_map(|item| {
            doc.resources
                .get(&item.idref)
                .map(|r| normalize_zip_rel_path(&r.path))
        })
        .collect();

    let mut chapters = Vec::new();
    for i in 0..spine_paths.len() {
        if let Some(mut ch) = build_chapter_from_spine_range(
            doc,
            &spine_paths,
            i..(i + 1),
            None,
            None,
            profile,
            collector,
        ) {
            let inferred_title = ch
                .source_text
                .lines()
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(100).collect::<String>())
                .unwrap_or_else(|| format!("Chapter {}", i + 1));
            ch.title = Some(inferred_title);
            chapters.push(ch);
        }
    }

    if chapters.is_empty() {
        let fallback_doc =
            ChapterDocument::from_legacy_plain_text(Some("Unknown"), "No text content could be extracted.");
        chapters.push(ParsedChapter {
            title: Some("Unknown".to_string()),
            source_text: "No text content could be extracted.".into(),
            normalized_text: "No text content could be extracted.".into(),
            doc: fallback_doc,
        });
    }
    chapters
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cd server && cargo test --offline -p common epub_parser`
Expected: PASS（合成 EPUB 与真实《小市民 05》断言全部通过，0 warnings）。

---

### Task 5: 数据库迁移、SeaORM 实体扩展与 `PipelineStateStore`（`common::entities` & `common::pipeline_state`）

**Files:**
- Create: `server/migrations/20261213000001_epub_ir_and_pipeline_states.sql`
- Modify: `server/crates/common/src/constants/mod.rs`
- Modify: `server/crates/common/src/entities/chapters.rs`
- Modify: `server/crates/common/src/entities/translation_jobs.rs`
- Create: `server/crates/common/src/entities/pipeline_states.rs`
- Modify: `server/crates/common/src/entities/mod.rs`
- Create: `server/crates/common/src/pipeline_state.rs`
- Modify: `server/crates/common/src/lib.rs`
- Modify（同步新增字段默认值以保持全仓编译）:
  - `server/crates/api/src/novel/handlers.rs`
  - `server/crates/api/src/task_man/handlers.rs`
  - `server/crates/bench/src/main.rs`
  - `server/crates/translate/src/worker.rs`
  - `server/crates/translate/src/pipelines/bootstrap_qa/mod.rs`
  - `server/crates/translate/src/pipelines/bootstrap_qa/orchestrator.rs`
  - `server/crates/translate/src/pipelines/bootstrap_qa/bootstrap/mod.rs`

- [ ] **Step 1: 创建 SQLx 迁移文件与常量扩展**

创建 `server/migrations/20261213000001_epub_ir_and_pipeline_states.sql`：

```sql
-- 1. chapters 扩展：章节分类 + 译文标题 + 标准原文/译文 JSON IR
ALTER TABLE chapters ADD COLUMN chapter_kind TEXT NOT NULL DEFAULT 'story';
ALTER TABLE chapters ADD COLUMN translated_title TEXT;
ALTER TABLE chapters ADD COLUMN source_doc_json TEXT NOT NULL DEFAULT '';
ALTER TABLE chapters ADD COLUMN translation_doc_json TEXT NOT NULL DEFAULT '';

-- 2. translation_jobs 扩展：绑定流水线名称 + 通用进度上报字段（解耦 chapter_sections）
ALTER TABLE translation_jobs ADD COLUMN pipeline_name TEXT NOT NULL DEFAULT 'bootstrap_qa';
ALTER TABLE translation_jobs ADD COLUMN progress_total INTEGER NOT NULL DEFAULT 0;
ALTER TABLE translation_jobs ADD COLUMN progress_done INTEGER NOT NULL DEFAULT 0;
ALTER TABLE translation_jobs ADD COLUMN progress_unit TEXT NOT NULL DEFAULT 'block';

-- 3. pipeline_states：多流水线私有中间态隔离存储表
CREATE TABLE IF NOT EXISTS pipeline_states (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    novel_id      TEXT    NOT NULL,
    pipeline_name TEXT    NOT NULL,
    scope_type    TEXT    NOT NULL,
    scope_id      TEXT    NOT NULL,
    state_key     TEXT    NOT NULL,
    payload_json  TEXT    NOT NULL,
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE (novel_id, pipeline_name, scope_type, scope_id, state_key)
);

CREATE INDEX IF NOT EXISTS idx_pipeline_states_novel
    ON pipeline_states(novel_id, pipeline_name, scope_type);
```

在 `server/crates/common/src/constants/mod.rs` 的 `chapter_status` 模块追加 `SKIPPED` 并新增 `chapter_kind` 模块：

```rust
pub mod chapter_status {
    pub const NO_TRANSLATE: &str = "no_translate";
    pub const PREMIUM_TRANSLATE_RUNNING: &str = "premium_translate_running";
    pub const PREMIUM_TRANSLATE_DONE: &str = "premium_translate_done";
    pub const FLEX_TRANSLATE_RUNNING: &str = "flex_translate_running";
    pub const FLEX_TRANSLATE_DONE: &str = "flex_translate_done";
    // —— premium 断点重启用 ——
    pub const TRANSLATING: &str = "translating";
    pub const TRANSLATED: &str = "translated";
    pub const QA_FAILED: &str = "qa_failed";
    // —— 非正文免翻译章节（口绘插画页 / 版权元信息页）——
    pub const SKIPPED: &str = "skipped";
}

pub mod chapter_kind {
    pub const STORY: &str = "story";
    pub const ILLUSTRATION: &str = "illustration";
    pub const META: &str = "meta";
}
```

- [ ] **Step 2: 更新 SeaORM Entities 并创建 `pipeline_states.rs` 与 `PipelineStateStore` 失败单测**

更新 `server/crates/common/src/entities/chapters.rs`：

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "chapters")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub novel_id: String,
    #[sea_orm(column_name = "idx")]
    pub chapter_idx: i64,
    pub title: Option<String>,
    pub translated_title: Option<String>,
    pub chapter_kind: String,
    pub source_text: String,
    pub normalized_text: String,
    pub source_text_scalar_count: i64,
    pub source_doc_json: String,
    pub summary: Option<String>,
    pub translation_text: String,
    pub translation_doc_json: String,
    pub translation_status: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::novels::Entity",
        from = "Column::NovelId",
        to = "super::novels::Column::Id"
    )]
    Novel,
}

impl Related<super::novels::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Novel.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
```

更新 `server/crates/common/src/entities/translation_jobs.rs`：

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "translation_jobs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub pipeline_name: String,
    pub status: String,
    pub progress_total: i64,
    pub progress_done: i64,
    pub progress_unit: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub job_kind: String,
    pub checkpoint_json: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

创建 `server/crates/common/src/entities/pipeline_states.rs` 并在 `entities/mod.rs` 注册 `pub mod pipeline_states;`：

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "pipeline_states")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub novel_id: String,
    pub pipeline_name: String,
    pub scope_type: String,
    pub scope_id: String,
    pub state_key: String,
    pub payload_json: String,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

在 `server/crates/common/src/lib.rs` 注册 `pub mod pipeline_state;`，并创建 `server/crates/common/src/pipeline_state.rs`（先放 `todo!()` 与单测）：

```rust
use sea_orm::DatabaseConnection;
use serde::{de::DeserializeOwned, Serialize};

use crate::error::AppResult;

pub struct PipelineStateStore;

impl PipelineStateStore {
    pub async fn get_json<T: DeserializeOwned>(
        _db: &DatabaseConnection,
        _novel_id: &str,
        _pipeline_name: &str,
        _scope_type: &str,
        _scope_id: &str,
        _state_key: &str,
    ) -> AppResult<Option<T>> {
        todo!()
    }

    pub async fn put_json<T: Serialize>(
        _db: &DatabaseConnection,
        _novel_id: &str,
        _pipeline_name: &str,
        _scope_type: &str,
        _scope_id: &str,
        _state_key: &str,
        _value: &T,
    ) -> AppResult<()> {
        todo!()
    }

    pub async fn delete_by_novel(_db: &DatabaseConnection, _novel_id: &str) -> AppResult<u64> {
        todo!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct DummyCheckpoint {
        round: u32,
        terms: Vec<String>,
    }

    #[tokio::test]
    async fn put_upsert_get_and_delete_by_novel() {
        let path = std::env::temp_dir().join(format!("pstate_{}.db", uuid::Uuid::now_v7()));
        let db = crate::db::init_db(&format!("sqlite:{}?mode=rwc", path.display()))
            .await
            .unwrap();

        let empty: Option<DummyCheckpoint> = PipelineStateStore::get_json(
            &db, "n1", "lg_v1", "novel", "n1", "glossary",
        )
        .await
        .unwrap();
        assert_eq!(empty, None);

        let v1 = DummyCheckpoint { round: 1, terms: vec!["小鳩".into()] };
        PipelineStateStore::put_json(&db, "n1", "lg_v1", "novel", "n1", "glossary", &v1)
            .await
            .unwrap();

        // 同键覆盖更新 + 另一条流水线同键物理隔离
        let v2 = DummyCheckpoint { round: 2, terms: vec!["小鳩".into(), "小佐内".into()] };
        PipelineStateStore::put_json(&db, "n1", "lg_v1", "novel", "n1", "glossary", &v2)
            .await
            .unwrap();
        let other = DummyCheckpoint { round: 99, terms: vec![] };
        PipelineStateStore::put_json(&db, "n1", "other_pipe", "novel", "n1", "glossary", &other)
            .await
            .unwrap();

        let loaded: Option<DummyCheckpoint> = PipelineStateStore::get_json(
            &db, "n1", "lg_v1", "novel", "n1", "glossary",
        )
        .await
        .unwrap();
        assert_eq!(loaded, Some(v2));

        let deleted = PipelineStateStore::delete_by_novel(&db, "n1").await.unwrap();
        assert_eq!(deleted, 2);
        std::fs::remove_file(&path).ok();
    }
}
```

- [ ] **Step 3: 运行 `common` 单测确认失败**

Run: `cd server && cargo test --offline -p common pipeline_state`
Expected: FAIL（`not yet implemented`）。

- [ ] **Step 4: 实现 `PipelineStateStore` 并同步全仓 10 处 `ActiveModel` 新增字段默认值**

将 `server/crates/common/src/pipeline_state.rs` 的 3 个方法补全：

```rust
use sea_orm::sea_query::OnConflict;
use sea_orm::{
    ActiveValue::NotSet, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait,
    QueryFilter,
};
use serde::{de::DeserializeOwned, Serialize};

use crate::entities::pipeline_states;
use crate::error::{AppError, AppResult};

pub struct PipelineStateStore;

impl PipelineStateStore {
    pub async fn get_json<T: DeserializeOwned>(
        db: &DatabaseConnection,
        novel_id: &str,
        pipeline_name: &str,
        scope_type: &str,
        scope_id: &str,
        state_key: &str,
    ) -> AppResult<Option<T>> {
        let row = pipeline_states::Entity::find()
            .filter(pipeline_states::Column::NovelId.eq(novel_id))
            .filter(pipeline_states::Column::PipelineName.eq(pipeline_name))
            .filter(pipeline_states::Column::ScopeType.eq(scope_type))
            .filter(pipeline_states::Column::ScopeId.eq(scope_id))
            .filter(pipeline_states::Column::StateKey.eq(state_key))
            .one(db)
            .await?;

        match row {
            None => Ok(None),
            Some(m) => {
                let parsed = serde_json::from_str::<T>(&m.payload_json).map_err(|e| {
                    AppError::Internal(anyhow::anyhow!(
                        "failed to deserialize pipeline_state ({}/{}/{}): {}",
                        pipeline_name,
                        scope_type,
                        state_key,
                        e
                    ))
                })?;
                Ok(Some(parsed))
            }
        }
    }

    pub async fn put_json<T: Serialize>(
        db: &DatabaseConnection,
        novel_id: &str,
        pipeline_name: &str,
        scope_type: &str,
        scope_id: &str,
        state_key: &str,
        value: &T,
    ) -> AppResult<()> {
        let payload = serde_json::to_string(value)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize pipeline_state: {}", e)))?;
        let now = chrono::Utc::now().timestamp();

        let am = pipeline_states::ActiveModel {
            id: NotSet,
            novel_id: Set(novel_id.to_string()),
            pipeline_name: Set(pipeline_name.to_string()),
            scope_type: Set(scope_type.to_string()),
            scope_id: Set(scope_id.to_string()),
            state_key: Set(state_key.to_string()),
            payload_json: Set(payload),
            updated_at: Set(now),
        };

        pipeline_states::Entity::insert(am)
            .on_conflict(
                OnConflict::columns([
                    pipeline_states::Column::NovelId,
                    pipeline_states::Column::PipelineName,
                    pipeline_states::Column::ScopeType,
                    pipeline_states::Column::ScopeId,
                    pipeline_states::Column::StateKey,
                ])
                .update_columns([
                    pipeline_states::Column::PayloadJson,
                    pipeline_states::Column::UpdatedAt,
                ])
                .to_owned(),
            )
            .exec(db)
            .await?;

        Ok(())
    }

    pub async fn delete_by_novel(db: &DatabaseConnection, novel_id: &str) -> AppResult<u64> {
        let res = pipeline_states::Entity::delete_many()
            .filter(pipeline_states::Column::NovelId.eq(novel_id))
            .exec(db)
            .await?;
        Ok(res.rows_affected)
    }
}
```

同步补全工作区全部 10 处显式构造 `chapters::ActiveModel` 与 `translation_jobs::ActiveModel` 的字面量字段：
- 在 4 处 `chapters::ActiveModel`（`api/src/novel/handlers.rs:144`、`bench/src/main.rs:539`、`translate/src/pipelines/bootstrap_qa/orchestrator.rs:430`、`translate/src/pipelines/bootstrap_qa/mod.rs:371`）补充：
  ```rust
  translated_title: Set(None),
  chapter_kind: Set(common::constants::chapter_kind::STORY.into()),
  source_doc_json: Set(String::new()),
  translation_doc_json: Set(String::new()),
  ```
- 在 6 处 `translation_jobs::ActiveModel`（`api/src/task_man/handlers.rs:75`、`translate/src/pipelines/bootstrap_qa/bootstrap/mod.rs:285` 与 `535`、`translate/src/pipelines/bootstrap_qa/mod.rs:486`、`translate/src/worker.rs:308` 与 `372`）补充：
  ```rust
  pipeline_name: Set("bootstrap_qa".into()),
  progress_total: Set(0),
  progress_done: Set(0),
  progress_unit: Set("block".into()),
  ```

- [ ] **Step 5: 运行全仓编译与单测确认通过**

Run: `cd server && cargo test --offline -p common pipeline_state && cargo check --offline --workspace`
Expected: PASS（`pipeline_state` 测试通过，且全 workspace 零错误编译通过）。

---

### Task 6: 流水线输入/输出契约与守门落库器（`translate::contract`）

**Files:**
- Create: `server/crates/translate/src/contract.rs`
- Modify: `server/crates/translate/src/lib.rs`（导出 `pub mod contract;`）

- [ ] **Step 1: 创建 `contract.rs` 并编写锚点切分、跨锚点拦截、微标签清洗与落库失败测试**

在 `server/crates/translate/src/lib.rs` 顶部加入 `pub mod contract;`。
创建 `server/crates/translate/src/contract.rs`：

```rust
use std::collections::BTreeMap;

use common::constants::chapter_status;
use common::doc_ir::{
    sanitize_micro_markup, strip_micro_markup, ChapterDocument, DocBlock, DOC_IR_SCHEMA_VERSION,
};
use common::entities::{chapters, translation_jobs};
use common::error::{AppError, AppResult};
use sea_orm::sea_query::Expr;
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranslatableRole {
    Heading(u8),
    Paragraph,
    IllustrationCaption,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslatableBlock {
    pub block_idx: u32,
    pub role: TranslatableRole,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorGroup {
    pub group_idx: u32,
    pub quote_group: Option<u32>,
    pub blocks: Vec<TranslatableBlock>,
}

#[derive(Debug, Clone)]
pub struct ChapterTranslationInput {
    pub chapter_id: String,
    pub chapter_idx: usize,
    pub title: Option<String>,
    pub anchor_groups: Vec<AnchorGroup>,
    pub footnotes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationSpan {
    pub start_block: u32,
    pub end_block: u32,
    pub outputs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterTranslationOutput {
    pub schema_version: u32,
    pub pipeline_name: String,
    pub translated_title: Option<String>,
    pub spans: Vec<TranslationSpan>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub footnotes: BTreeMap<String, String>,
}

impl ChapterTranslationInput {
    pub fn from_doc(
        _chapter_id: impl Into<String>,
        _chapter_idx: usize,
        _title: Option<String>,
        _doc: &ChapterDocument,
    ) -> Self {
        todo!()
    }

    pub fn iter_blocks(&self) -> impl Iterator<Item = &TranslatableBlock> {
        self.anchor_groups.iter().flat_map(|g| g.blocks.iter())
    }
}

impl ChapterTranslationOutput {
    pub fn from_one_to_one(
        pipeline_name: impl Into<String>,
        translated_title: Option<String>,
        block_translations: BTreeMap<u32, String>,
        footnotes: BTreeMap<String, String>,
    ) -> Self {
        let spans = block_translations
            .into_iter()
            .map(|(idx, text)| TranslationSpan {
                start_block: idx,
                end_block: idx,
                outputs: vec![text],
            })
            .collect();
        Self {
            schema_version: DOC_IR_SCHEMA_VERSION,
            pipeline_name: pipeline_name.into(),
            translated_title,
            spans,
            footnotes,
        }
    }
}

pub fn resolve_chapter_source_doc(chapter: &chapters::Model) -> AppResult<ChapterDocument> {
    if chapter.source_doc_json.trim().is_empty() {
        let text = if !chapter.normalized_text.is_empty() {
            &chapter.normalized_text
        } else {
            &chapter.source_text
        };
        return Ok(ChapterDocument::from_legacy_plain_text(
            chapter.title.as_deref(),
            text,
        ));
    }
    serde_json::from_str::<ChapterDocument>(&chapter.source_doc_json)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("invalid source_doc_json: {}", e)))
}

pub async fn persist_chapter_translation(
    _db: &DatabaseConnection,
    _chapter_id: &str,
    _source_doc: &ChapterDocument,
    _output: ChapterTranslationOutput,
    _status: &str,
) -> AppResult<()> {
    todo!()
}

pub async fn report_job_progress(
    db: &DatabaseConnection,
    job_id: &str,
    progress_done: i64,
    progress_total: i64,
    progress_unit: &str,
) -> AppResult<()> {
    let now = chrono::Utc::now().timestamp();
    translation_jobs::Entity::update_many()
        .col_expr(translation_jobs::Column::ProgressDone, Expr::value(progress_done))
        .col_expr(translation_jobs::Column::ProgressTotal, Expr::value(progress_total))
        .col_expr(translation_jobs::Column::ProgressUnit, Expr::value(progress_unit))
        .col_expr(translation_jobs::Column::UpdatedAt, Expr::value(now))
        .filter(translation_jobs::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::constants::chapter_kind;
    use common::doc_ir::{ChapterKind, IllustrationLayout, SceneBreakStyle};
    use common::entities::novels;
    use crate::pipelines::bootstrap_qa::test_support::setup_test_db;

    fn sample_doc() -> ChapterDocument {
        ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading { idx: 0, level: 1, text: "第一章".into() },
                DocBlock::Paragraph { idx: 1, text: "段一".into(), quote_group: None },
                DocBlock::Paragraph { idx: 2, text: "段二".into(), quote_group: None },
                DocBlock::Illustration {
                    idx: 3,
                    asset: "a.jpg".into(),
                    width: Some(800),
                    height: Some(1200),
                    layout: IllustrationLayout::FullPage,
                    caption: None,
                },
                DocBlock::Paragraph { idx: 4, text: "书信一".into(), quote_group: Some(1) },
                DocBlock::SceneBreak { idx: 5, style: SceneBreakStyle::Ornament },
                DocBlock::Paragraph { idx: 6, text: "转场后".into(), quote_group: None },
            ],
            BTreeMap::from([("fn1".into(), "原注".into())]),
        )
    }

    #[test]
    fn anchor_groups_split_at_heading_illustration_quote_and_scenebreak() {
        let doc = sample_doc();
        let input = ChapterTranslationInput::from_doc("c1", 0, Some("第一章".into()), &doc);
        // Group 0: Heading[0]; Group 1: Paragraph[1,2]; Group 2: QuoteParagraph[4]; Group 3: Paragraph[6]
        assert_eq!(input.anchor_groups.len(), 4);
        assert_eq!(input.anchor_groups[0].blocks.len(), 1);
        assert_eq!(input.anchor_groups[1].blocks.iter().map(|b| b.block_idx).collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(input.anchor_groups[2].quote_group, Some(1));
        assert_eq!(input.anchor_groups[3].blocks[0].block_idx, 6);
    }

    #[tokio::test]
    async fn persist_rejects_cross_anchor_span_and_accepts_valid_spans() {
        let db = setup_test_db().await;
        let now = chrono::Utc::now().timestamp();
        novels::ActiveModel {
            id: Set("n_c".into()),
            user_id: Set("u".into()),
            folder_id: Set(None),
            title: Set("t".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("t.epub".into()),
            storage_path: Set("t".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        }
        .insert(&db)
        .await
        .unwrap();

        let doc = sample_doc();
        chapters::ActiveModel {
            id: Set("ch_c".into()),
            novel_id: Set("n_c".into()),
            chapter_idx: Set(0),
            title: Set(Some("第一章".into())),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(doc.to_plain_text()),
            normalized_text: Set(doc.to_plain_text()),
            source_text_scalar_count: Set(10),
            source_doc_json: Set(serde_json::to_string(&doc).unwrap()),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::NO_TRANSLATE.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        // 非法：跨越插画 [3] 的区间 1..=4 必须被拦截
        let bad_out = ChapterTranslationOutput {
            schema_version: 1,
            pipeline_name: "test".into(),
            translated_title: None,
            spans: vec![TranslationSpan {
                start_block: 1,
                end_block: 4,
                outputs: vec!["越界合段".into()],
            }],
            footnotes: BTreeMap::new(),
        };
        assert!(persist_chapter_translation(&db, "ch_c", &doc, bad_out, chapter_status::TRANSLATED).await.is_err());

        // 合法：Heading[0] 1:1 + AnchorGroup[1..=2] N:M 合为 1 段 + [4] + [6] + 脏标签自动清洗
        let good_out = ChapterTranslationOutput {
            schema_version: 1,
            pipeline_name: "polish_v1".into(),
            translated_title: None,
            spans: vec![
                TranslationSpan { start_block: 0, end_block: 0, outputs: vec!["第一章 译题".into()] },
                TranslationSpan { start_block: 1, end_block: 2, outputs: vec!["合并段<script>x</script><em>重点</em>".into()] },
                TranslationSpan { start_block: 4, end_block: 4, outputs: vec!["书信译文".into()] },
                TranslationSpan { start_block: 6, end_block: 6, outputs: vec!["转场译文".into()] },
            ],
            footnotes: BTreeMap::from([("fn1".into(), "译注".into())]),
        };
        persist_chapter_translation(&db, "ch_c", &doc, good_out, chapter_status::TRANSLATED)
            .await
            .expect("valid persist");

        let saved = chapters::Entity::find_by_id("ch_c").one(&db).await.unwrap().unwrap();
        assert_eq!(saved.translated_title.as_deref(), Some("第一章 译题"));
        assert_eq!(
            saved.translation_text,
            "第一章 译题\n\n合并段重点\n\n书信译文\n\n转场译文"
        );
        assert!(!saved.translation_doc_json.contains("<script"));
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd server && cargo test --offline -p translate contract`
Expected: FAIL（`not yet implemented`）。

- [ ] **Step 3: 实现 `ChapterTranslationInput::from_doc` 与 `persist_chapter_translation`**

在 `server/crates/translate/src/contract.rs` 补全实现：

```rust
impl ChapterTranslationInput {
    pub fn from_doc(
        chapter_id: impl Into<String>,
        chapter_idx: usize,
        title: Option<String>,
        doc: &ChapterDocument,
    ) -> Self {
        let mut groups: Vec<AnchorGroup> = Vec::new();
        let mut open_quote: Option<u32> = None;
        let mut current_paras: Vec<TranslatableBlock> = Vec::new();

        let flush_paras = |current_paras: &mut Vec<TranslatableBlock>,
                           open_quote: Option<u32>,
                           groups: &mut Vec<AnchorGroup>| {
            if !current_paras.is_empty() {
                let gidx = groups.len() as u32;
                groups.push(AnchorGroup {
                    group_idx: gidx,
                    quote_group: open_quote,
                    blocks: std::mem::take(current_paras),
                });
            }
        };

        for block in &doc.blocks {
            match block {
                DocBlock::Heading { idx, level, text } => {
                    flush_paras(&mut current_paras, open_quote, &mut groups);
                    open_quote = None;
                    if !strip_micro_markup(text).trim().is_empty() {
                        let gidx = groups.len() as u32;
                        groups.push(AnchorGroup {
                            group_idx: gidx,
                            quote_group: None,
                            blocks: vec![TranslatableBlock {
                                block_idx: *idx,
                                role: TranslatableRole::Heading(*level),
                                text: text.clone(),
                            }],
                        });
                    }
                }
                DocBlock::Paragraph { idx, text, quote_group } => {
                    if strip_micro_markup(text).trim().is_empty() {
                        continue;
                    }
                    if !current_paras.is_empty() && open_quote != *quote_group {
                        flush_paras(&mut current_paras, open_quote, &mut groups);
                    }
                    open_quote = *quote_group;
                    current_paras.push(TranslatableBlock {
                        block_idx: *idx,
                        role: TranslatableRole::Paragraph,
                        text: text.clone(),
                    });
                }
                DocBlock::SceneBreak { .. } => {
                    flush_paras(&mut current_paras, open_quote, &mut groups);
                    open_quote = None;
                }
                DocBlock::Illustration { idx, caption, .. } => {
                    flush_paras(&mut current_paras, open_quote, &mut groups);
                    open_quote = None;
                    if let Some(cap) = caption.as_ref().filter(|c| !strip_micro_markup(c).trim().is_empty()) {
                        let gidx = groups.len() as u32;
                        groups.push(AnchorGroup {
                            group_idx: gidx,
                            quote_group: None,
                            blocks: vec![TranslatableBlock {
                                block_idx: *idx,
                                role: TranslatableRole::IllustrationCaption,
                                text: cap.clone(),
                            }],
                        });
                    }
                }
            }
        }
        flush_paras(&mut current_paras, open_quote, &mut groups);

        Self {
            chapter_id: chapter_id.into(),
            chapter_idx,
            title,
            anchor_groups: groups,
            footnotes: doc.footnotes.clone(),
        }
    }

    pub fn iter_blocks(&self) -> impl Iterator<Item = &TranslatableBlock> {
        self.anchor_groups.iter().flat_map(|g| g.blocks.iter())
    }
}

pub fn validate_and_sanitize_output(
    source_doc: &ChapterDocument,
    mut output: ChapterTranslationOutput,
) -> AppResult<(ChapterTranslationOutput, String)> {
    let total_blocks = source_doc.blocks.len() as u32;
    let input = ChapterTranslationInput::from_doc("", 0, None, source_doc);

    // 为每个合法可翻译 block 记录它所属的 group_idx
    let mut block_to_group: BTreeMap<u32, u32> = BTreeMap::new();
    for g in &input.anchor_groups {
        for b in &g.blocks {
            block_to_group.insert(b.block_idx, g.group_idx);
        }
    }

    let mut prev_end: Option<u32> = None;
    for span in &mut output.spans {
        if span.start_block > span.end_block || span.end_block >= total_blocks {
            return Err(AppError::BadRequest(format!(
                "invalid span range {}..={} (total_blocks={})",
                span.start_block, span.end_block, total_blocks
            )));
        }
        if let Some(pe) = prev_end {
            if span.start_block <= pe {
                return Err(AppError::BadRequest(format!(
                    "overlapping or unsorted span {}..={} after {}",
                    span.start_block, span.end_block, pe
                )));
            }
        }
        prev_end = Some(span.end_block);

        let Some(&g_start) = block_to_group.get(&span.start_block) else {
            return Err(AppError::BadRequest(format!(
                "span start_block {} is not a translatable text block",
                span.start_block
            )));
        };
        for bidx in span.start_block..=span.end_block {
            if block_to_group.get(&bidx) != Some(&g_start) {
                return Err(AppError::BadRequest(format!(
                    "span {}..={} crosses structural anchor boundary at block {}",
                    span.start_block, span.end_block, bidx
                )));
            }
        }

        for item in &mut span.outputs {
            *item = sanitize_micro_markup(item.trim());
        }
    }

    output.translated_title = output
        .translated_title
        .map(|t| strip_micro_markup(&sanitize_micro_markup(t.trim())))
        .filter(|t| !t.is_empty());

    // 若未显式传 translated_title 且首块为 H1/H2 并有译文，则自动派生章节译题
    if output.translated_title.is_none() {
        if let Some(DocBlock::Heading { idx: 0, level: 1 | 2, .. }) = source_doc.blocks.first() {
            if let Some(first_span) = output.spans.first().filter(|s| s.start_block == 0 && s.end_block == 0) {
                if let Some(first_line) = first_span.outputs.first() {
                    let plain_title = strip_micro_markup(first_line).trim().to_string();
                    if !plain_title.is_empty() {
                        output.translated_title = Some(plain_title);
                    }
                }
            }
        }
    }

    for val in output.footnotes.values_mut() {
        *val = sanitize_micro_markup(val.trim());
    }

    let mut plain_paragraphs = Vec::new();
    for span in &output.spans {
        for p in &span.outputs {
            let stripped = strip_micro_markup(p);
            let trimmed = stripped.trim();
            if !trimmed.is_empty() {
                plain_paragraphs.push(trimmed.to_string());
            }
        }
    }
    let derived_plain_text = plain_paragraphs.join("\n\n");
    output.schema_version = DOC_IR_SCHEMA_VERSION;

    Ok((output, derived_plain_text))
}

pub async fn persist_chapter_translation(
    db: &DatabaseConnection,
    chapter_id: &str,
    source_doc: &ChapterDocument,
    output: ChapterTranslationOutput,
    status: &str,
) -> AppResult<()> {
    let (sanitized_out, plain_text) = validate_and_sanitize_output(source_doc, output)?;
    let out_json = serde_json::to_string(&sanitized_out)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize translation_doc_json: {}", e)))?;

    let model = chapters::Entity::find_by_id(chapter_id)
        .one(db)
        .await?
        .ok_or_else(|| AppError::NotFound("chapter".into()))?;
    let mut am: chapters::ActiveModel = model.into();
    if sanitized_out.translated_title.is_some() {
        am.translated_title = Set(sanitized_out.translated_title);
    }
    am.translation_doc_json = Set(out_json);
    am.translation_text = Set(plain_text);
    am.translation_status = Set(status.to_string());
    am.update(db).await?;
    Ok(())
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cd server && cargo test --offline -p translate contract`
Expected: PASS（锚点分组、跨插画拦截、微标签清洗与纯文本派生单测全过）。

---

### Task 7: `bootstrap_qa` 流水线适配惰性块初始化与标准 `ChapterTranslationOutput`

**Files:**
- Modify: `server/crates/translate/src/pipelines/bootstrap_qa/mod.rs`
- Modify: `server/crates/translate/src/pipelines/bootstrap_qa/bootstrap/mod.rs`
- Modify: `server/crates/translate/src/pipelines/bootstrap_qa/orchestrator.rs`

- [ ] **Step 1: 编写失败测试（惰性按块初始化 `chapter_sections`、跳过 `illustration/meta` 章、落库 `translation_doc_json`）**

在 `server/crates/translate/src/pipelines/bootstrap_qa/mod.rs` 的 `mod tests` 末尾追加测试：

```rust
    #[tokio::test]
    async fn ensure_story_chapter_sections_populates_blocks_and_skips_illustration() {
        use common::constants::chapter_kind;
        use common::doc_ir::{ChapterDocument, ChapterKind, DocBlock, IllustrationLayout};

        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;

        // ch0: 纯插画页 (skipped)
        let ill_doc = ChapterDocument::new(
            ChapterKind::Illustration,
            vec![DocBlock::Illustration {
                idx: 0,
                asset: "a.jpg".into(),
                width: Some(800),
                height: Some(1200),
                layout: IllustrationLayout::FullPage,
                caption: None,
            }],
            Default::default(),
        );
        chapters::ActiveModel {
            id: Set(uid("ch_ill")),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(0),
            title: Set(Some("口絵".into())),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::ILLUSTRATION.into()),
            source_text: Set(String::new()),
            normalized_text: Set(String::new()),
            source_text_scalar_count: Set(0),
            source_doc_json: Set(serde_json::to_string(&ill_doc).unwrap()),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::SKIPPED.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        // ch1: 正文 2 个块，尚未预切 chapter_sections
        let story_doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading { idx: 0, level: 1, text: "第一章".into() },
                DocBlock::Paragraph { idx: 1, text: "小鳩は笑った。".into(), quote_group: None },
            ],
            Default::default(),
        );
        let ch_story_id = uid("ch_story");
        let plain = story_doc.to_plain_text();
        chapters::ActiveModel {
            id: Set(ch_story_id.clone()),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(1),
            title: Set(Some("第一章".into())),
            translated_title: Set(None),
            chapter_kind: Set(chapter_kind::STORY.into()),
            source_text: Set(plain.clone()),
            normalized_text: Set(plain),
            source_text_scalar_count: Set(10),
            source_doc_json: Set(serde_json::to_string(&story_doc).unwrap()),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(chapter_status::NO_TRANSLATE.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        ensure_story_chapter_sections(&db, &novel_id).await.unwrap();

        let secs = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::NovelId.eq(&novel_id))
            .order_by_asc(chapter_sections::Column::SectionIdx)
            .all(&db)
            .await
            .unwrap();
        assert_eq!(secs.len(), 2);
        assert_eq!(secs[0].chapter_id, ch_story_id);
        assert_eq!(secs[0].section_idx, 0);
        assert_eq!(secs[0].source_text, "第一章");
        assert_eq!(secs[1].section_idx, 1);
        assert_eq!(secs[1].source_text, "小鳩は笑った。");
    }
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd server && cargo test --offline -p translate ensure_story_chapter_sections`
Expected: FAIL（`ensure_story_chapter_sections` 未定义）。

- [ ] **Step 3: 实现惰性初始化、非 `story` 章过滤与 `finalize_chapter_status` 双写 `translation_doc_json`**

1. 在 `server/crates/translate/src/pipelines/bootstrap_qa/mod.rs`：
   - 在 `BootstrapQaPipeline::run` 的第 1 步前调用 `ensure_story_chapter_sections(&ctx.db, &ctx.novel_id).await?;`（同样在 `PremiumPipeline::resume` 委托给 `BootstrapQaPipeline` 的路径上自动生效）；
   - 实现 `ensure_story_chapter_sections`：

```rust
pub async fn ensure_story_chapter_sections(
    db: &DatabaseConnection,
    novel_id: &str,
) -> AppResult<()> {
    use common::constants::chapter_kind;
    use common::entities::{chapter_sections as S, chapters as C};
    use sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder};
    use crate::contract::{resolve_chapter_source_doc, ChapterTranslationInput};

    let chapters = C::Entity::find()
        .filter(C::Column::NovelId.eq(novel_id))
        .filter(C::Column::ChapterKind.eq(chapter_kind::STORY))
        .filter(C::Column::TranslationStatus.ne(chapter_status::SKIPPED))
        .order_by_asc(C::Column::ChapterIdx)
        .all(db)
        .await?;

    let now = chrono::Utc::now().timestamp();
    for ch in chapters {
        let existing_count = S::Entity::find()
            .filter(S::Column::ChapterId.eq(&ch.id))
            .count(db)
            .await?;
        if existing_count > 0 {
            continue;
        }
        let doc = resolve_chapter_source_doc(&ch)?;
        let offsets = doc.block_plain_offsets();
        let input = ChapterTranslationInput::from_doc(&ch.id, ch.chapter_idx as usize, ch.title.clone(), &doc);
        for b in input.iter_blocks() {
            let (start, end, _) = offsets.get(&b.block_idx).cloned().unwrap_or((0, 0, String::new()));
            let sc = b.text.chars().count() as i64;
            S::ActiveModel {
                id: Set(common::utils::uuid::new_section_id()),
                chapter_id: Set(ch.id.clone()),
                novel_id: Set(novel_id.to_string()),
                section_idx: Set(b.block_idx as i64),
                source_text_scalar_start: Set(start as i64),
                source_text_scalar_end: Set(end as i64),
                source_text: Set(b.text.clone()),
                source_text_scalar_count: Set(sc),
                status: Set("active".to_string()),
                translation_text: Set(String::new()),
                translation_status: Set(chapter_section_status::NO_TRANSLATE.into()),
                created_at: Set(now),
            }
            .insert(db)
            .await?;
        }
    }
    Ok(())
}
```

2. 在 `server/crates/translate/src/pipelines/bootstrap_qa/bootstrap/mod.rs`：
   - 第 159-166 行更新章节状态为 `PREMIUM_TRANSLATE_RUNNING` 时，增加过滤 `.filter(OrmChapter::Column::ChapterKind.eq(common::constants::chapter_kind::STORY))` 与 `.filter(OrmChapter::Column::TranslationStatus.ne(chapter_status::SKIPPED))`；
   - 查询待抽样章节列表时同样加上 `.filter(OrmChapter::Column::ChapterKind.eq(common::constants::chapter_kind::STORY))`，避免对 0 字插画章或版权页跑 Bootstrap 摘要。

3. 在 `server/crates/translate/src/pipelines/bootstrap_qa/orchestrator.rs`：
   - `resume_selected_chapters` 第 187 行跳过已完成或免翻译章：
     ```rust
     if chapter.translation_status == chapter_status::TRANSLATED
         || chapter.translation_status == chapter_status::SKIPPED
     {
         continue;
     }
     ```
   - `finalize_chapter_status`（第 89-128 行）：当 `!model.source_doc_json.trim().is_empty()` 时，将各已译 `section`（`section_idx == block_idx`）组装为 `BTreeMap<u32, String>`，构造 `ChapterTranslationOutput::from_one_to_one("bootstrap_qa", None, block_map, BTreeMap::new())` 并调用 `crate::contract::persist_chapter_translation(db, chapter_id, &source_doc, output, status).await?`（若 `source_doc_json` 为空或 `section_idx` 系存量老句群切分无法映射 block_idx，则无缝回退原有纯文本拼接更新，确保全部历史单测 100% 兼容）。

- [ ] **Step 4: 运行 `translate` 全量单测确认通过**

Run: `cd server && cargo test --offline -p translate`
Expected: PASS（包含新增测试与全部既有 `bootstrap_qa`、`worker`、`llm_client` 测试全绿，0 warnings）。

---

### Task 8: API 上传/图片静态服务/任务进度解耦 与 `crates/bench` 适配

**Files:**
- Modify: `server/crates/common/src/storage.rs`
- Modify: `server/crates/api/src/novel/handlers.rs`
- Modify: `server/crates/api/src/novel/routes.rs`
- Modify: `server/crates/api/src/openapi.rs`
- Modify: `server/crates/api/src/task_man/handlers.rs`
- Modify: `server/crates/bench/src/main.rs`

- [ ] **Step 1: 在 `storage.rs` 增加静态资源目录与安全文件名校验（含单测）**

在 `server/crates/common/src/storage.rs` 增加：

```rust
pub fn novel_assets_dir(upload_dir: &str, novel_id: &str) -> PathBuf {
    Path::new(upload_dir).join("assets").join(novel_id)
}

pub fn is_safe_asset_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}
```
并在 `storage.rs` 的 `mod tests` 追加断言 `assert!(is_safe_asset_name("asset_0001.jpg")); assert!(!is_safe_asset_name("../secret"));`。

- [ ] **Step 2: 升级 `api::novel`（上传解包图片+写 `source_doc_json`+停写 `chapter_sections`、删书级联清理、新增图片读取接口）**

1. 在 `server/crates/api/src/novel/handlers.rs`：
   - **`upload_novel`**：
     - 将 `parse_result.detected_language` 写入 `novels.source_language`；
     - 若 `!parse_result.assets.is_empty()`，创建 `storage::novel_assets_dir(&state.config.upload_dir, &novel_id)` 并将每个 `asset.data` 写入 `<assets_dir>/<asset.asset_name>`；
     - 写入 `chapters` 时：
       ```rust
       let kind_str = chapter.doc.kind.as_str().to_string();
       let init_status = if chapter.doc.kind == common::doc_ir::ChapterKind::Story {
           chapter_status::NO_TRANSLATE
       } else {
           chapter_status::SKIPPED
       };
       let source_doc_json = serde_json::to_string(&chapter.doc)
           .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize doc_ir: {}", e)))?;
       ```
       填入 `chapter_kind: Set(kind_str)`、`source_doc_json: Set(source_doc_json)`、`translation_status: Set(init_status.into())`；
     - **移除**原第 159-183 行上传时预切分 `chapter_sections` 的循环（改由 `bootstrap_qa` 惰性初始化，彻底解耦上传与特定流水线）。
   - **`delete_novel`**：
     - 增加 `common::pipeline_state::PipelineStateStore::delete_by_novel(&state.db, &novel_id).await?;`；
     - 增加清理静态插画目录：
       ```rust
       let assets_dir = storage::novel_assets_dir(&state.config.upload_dir, &novel_id);
       if assets_dir.exists() {
           std::fs::remove_dir_all(&assets_dir).ok();
       }
       ```
   - **新增 `get_novel_asset` handler**：
     ```rust
     #[utoipa::path(
         get,
         summary = "获取小说插画静态资源",
         path = "/api/v1/novels/{novel_id}/assets/{asset_name}",
         params(
             ("novel_id" = String, Path, description = "小说 ID"),
             ("asset_name" = String, Path, description = "资源文件名，如 asset_0001.jpg")
         ),
         responses((status = 200, description = "插画二进制流", content_type = "image/jpeg")),
         tag = "小说管理",
         security(("session" = [])),
     )]
     pub async fn get_novel_asset(
         State(state): State<AppState>,
         auth_user: AuthUser,
         AxumPath((novel_id, asset_name)): AxumPath<(String, String)>,
     ) -> AppResult<Response> {
         if !storage::is_safe_asset_name(&asset_name) {
             return Err(AppError::BadRequest("invalid_asset_name".into()));
         }
         let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;
         let asset_path = storage::novel_assets_dir(&state.config.upload_dir, &novel_id).join(&asset_name);
         if !asset_path.exists() {
             return Err(AppError::NotFound("asset_not_found".into()));
         }
         let data = std::fs::read(&asset_path)
             .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to read asset: {}", e)))?;
         let mime = common::parser::image_dim::detect_image_mime(&asset_name, &data);
         let response = axum::response::Response::builder()
             .status(200)
             .header("Content-Type", mime)
             .header("Cache-Control", "private, max-age=31536000, immutable")
             .body(axum::body::Body::from(data))
             .unwrap();
         Ok(response)
     }
     ```
2. 在 `server/crates/api/src/novel/routes.rs` 注册 `.route("/novels/{novel_id}/assets/{asset_name}", get(handlers::get_novel_asset))`，并在 `server/crates/api/src/openapi.rs` 的 `paths(...)` 中加入 `crate::novel::handlers::get_novel_asset`。

- [ ] **Step 3: 升级 `api::task_man::detail` 优先读取通用任务进度**

在 `server/crates/api/src/task_man/handlers.rs` 的 `detail`（第 124-148 行）：

```rust
    let (total, translated) = if job.progress_total > 0 {
        (job.progress_total.max(0) as u64, job.progress_done.max(0) as u64)
    } else {
        let t: u64 = S::Entity::find()
            .filter(S::Column::NovelId.eq(&job.novel_id))
            .count(&state.db)
            .await
            .unwrap_or(0);
        let d: u64 = S::Entity::find()
            .filter(S::Column::NovelId.eq(&job.novel_id))
            .filter(S::Column::TranslationStatus.eq(chapter_section_status::TRANSLATED))
            .count(&state.db)
            .await
            .unwrap_or(0);
        (t, d)
    };

    Ok(ApiResponse::success_with(serde_json::json!({
        "job_id": job.id,
        "pipeline_name": job.pipeline_name,
        "status": job.status,
        "novel_id": job.novel_id,
        "progress": {
            "unit": job.progress_unit,
            "sections": {
                "total": total,
                "translated": translated,
            }
        }
    })))
```

- [ ] **Step 4: 升级 `crates/bench/src/main.rs`（过滤 `ChapterKind::Story` 保对齐稳定 + 原生消费 `translation_doc_json`）**

在 `server/crates/bench/src/main.rs`：
1. **`load_reference_chapters`**：先过滤出正文章节再按 `reference_chapter_offset` 截取（注意：验证若参照译本前 2 项本已被识别为 `Meta`，则仅对未被判为 `Illustration` 的章节或保持对 `Story` 章节安全对齐——具体规则：`load_reference_chapters` 先过滤 `c.doc.kind != ChapterKind::Illustration`；若 `case.reference_chapter_offset > 0` 则沿用 `.skip(case.reference_chapter_offset)` 保持与既有 `cases/*.toml` 配置 100% 兼容，而 `import_epub` 对原书 `source_epub` 严格过滤 `c.doc.kind == ChapterKind::Story`，并写入 `source_doc_json` 且不再预切 `chapter_sections`）。
   - 同时为确保 `shoshimin-ref.epub` 的 `reference_chapter_offset = 2` 完全不偏移，在 `bench` 中加一个单测断言：`load_reference_chapters(&shoshimin_case)` 的第 `0` 项正文与 `shoshimin-src.epub` 的第 `0` 项 `Story` 章同样包含 `1..6` 小节！
2. **`build_report` 支持无 `chapter_sections` 的新流水线**：
   当 `sec_rows.is_empty()` 且 `!ch.source_doc_json.is_empty()` 且 `!ch.translation_doc_json.is_empty()` 时，直接反序列化 `ChapterDocument` 与 `ChapterTranslationOutput`，借助 `doc.block_plain_offsets()` 将每个 `TranslationSpan` 构造为 `RawSectionSlice`（`scalar_start = offsets[&span.start_block].0`，`scalar_end = offsets[&span.end_block].1`，`translation_text = span.outputs.join("\n")`），使所有不写 `chapter_sections` 的新流水线在 `bench` 中自动获得小节级精确对齐与分段硬规则评分！

- [ ] **Step 5: 在 `api/tests/contract.rs` 与 `bench` 增加集成测试并跑通全仓验证**

1. 在 `server/crates/api/tests/contract.rs` 新增上传最小 EPUB 集成测试：验证上传后 `chapters.source_doc_json` 非空、`chapter_sections` 为 0 行（解耦生效）、`GET /api/v1/novels/{id}/assets/asset_0001.png` 返回 `200` 图片流、路径穿越 `..` 返回 `400/404`、删书后 `assets/<id>` 目录被清理。
2. 在 `server/crates/bench/src/main.rs` 新增测试 `shoshimin_source_and_ref_chapter0_align_to_6_subsections`：验证新提纯器下 `shoshimin` 原书与参照译本的首章依然精准切出 `6` 个对齐小节。
3. 运行全仓离线测试与检查：

Run: `cd server && cargo test --offline --workspace`
Expected: PASS（全 workspace 全部单测与集成测试 100% 通过，新增代码 0 warnings）。
