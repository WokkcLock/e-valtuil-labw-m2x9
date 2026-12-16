//! 阅读器渲染文档：把章节源文档（结构）与某条流水线的译文（按块 idx 锚定的 span）合成逐块对照的 `RenderDoc`，
//! 随 `GET /translation/chapter/{id}` 下发给阅读器。
//!
//! 纯函数层，不查库：handler 取好 `chapters.source_doc_json` 与 `chapter_translations.translation_doc_json` 后调用。
//!
//! - 不可翻译的块（场景分隔、插画）按原位放回；
//! - span 的 outputs 数与覆盖的块数相等 → 一一对应；不等（合段 / 拆段）→ 全部输出落在 `start_block`，
//!   其余被合走的源块标 `absorbed`（译文模式不显示，原文模式照常显示）；
//! - 文本一律再过一遍微标记白名单清洗，`*_html` 字段可直接当 HTML 片段渲染。

use std::collections::{BTreeMap, BTreeSet};

use common::doc_ir::{
    ChapterDocument, ChapterKind, DOC_IR_SCHEMA_VERSION, DocBlock, sanitize_micro_markup,
};
use serde::Serialize;
use utoipa::ToSchema;

use translate::contract::ChapterTranslationOutput;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RenderBlockKind {
    Heading,
    Paragraph,
    SceneBreak,
    Illustration,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RenderBlock {
    pub idx: u32,
    #[serde(rename = "type")]
    pub kind: RenderBlockKind,
    /// heading 专用：1..6
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<u8>,
    /// paragraph 专用：引文组（同一组的段落连续渲染为引文块）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote_group: Option<u32>,
    /// scene_break 专用：blank / ornament
    #[schema(value_type = Option<String>)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<common::doc_ir::SceneBreakStyle>,
    /// illustration 专用
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// full_page / block
    #[schema(value_type = Option<String>)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<common::doc_ir::IllustrationLayout>,
    /// 原文（heading / paragraph 为正文，illustration 为图注；空段落为 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_html: Option<String>,
    /// 译文（没有译这一块时为 None）；合段 / 拆段时多个输出用空行拼接
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation_html: Option<String>,
    /// 被合段译走的源块：内容已并入前一块的译文，译文模式不显示
    pub absorbed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RenderFootnote {
    pub id: String,
    pub source_html: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation_html: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RenderDoc {
    pub schema_version: u32,
    /// story / illustration / meta
    #[schema(value_type = String)]
    pub kind: ChapterKind,
    pub title: Option<String>,
    pub translated_title: Option<String>,
    /// 这一章是否至少有一块译文
    pub translated: bool,
    pub blocks: Vec<RenderBlock>,
    /// 源文档与译文脚注的并集，按 id 升序
    pub footnotes: Vec<RenderFootnote>,
}

/// 解析 `chapter_translations.translation_doc_json`。空串 / 非法 JSON / schema 版本不符都当作「没有译文」，
/// 让阅读器退回原文而不是整章打不开。
pub fn parse_translation_output(json: &str) -> Option<ChapterTranslationOutput> {
    if json.trim().is_empty() {
        return None;
    }
    let output: ChapterTranslationOutput = serde_json::from_str(json).ok()?;
    (output.schema_version == DOC_IR_SCHEMA_VERSION).then_some(output)
}

fn html(text: &str) -> String {
    sanitize_micro_markup(text.trim())
}

/// 没有可见文字的块（空段落、空图注）不渲染。
fn visible_html(text: &str) -> Option<String> {
    (!common::doc_ir::strip_micro_markup(text).trim().is_empty()).then(|| html(text))
}

/// 每个 translatable 块的译文；`(block_idx → 译文)`，以及被合段译走的块 idx。
fn anchor_translations(
    output: Option<&ChapterTranslationOutput>,
) -> (BTreeMap<u32, String>, BTreeSet<u32>) {
    let Some(output) = output else {
        return (BTreeMap::new(), BTreeSet::new());
    };
    let mut by_block = BTreeMap::new();
    let mut absorbed = BTreeSet::new();
    for span in &output.spans {
        if span.start_block > span.end_block || span.outputs.is_empty() {
            continue;
        }
        let covered = u64::from(span.end_block - span.start_block) + 1;
        if u64::try_from(span.outputs.len()) == Ok(covered) {
            for (i, text) in span.outputs.iter().enumerate() {
                by_block.insert(span.start_block + i as u32, text.clone());
            }
        } else {
            by_block.insert(span.start_block, span.outputs.join("\n\n"));
            absorbed.extend((span.start_block + 1)..=span.end_block);
        }
    }
    (by_block, absorbed)
}

/// 把源文档与译文（可为空）合成为逐块对照的渲染文档。
pub fn compose_render_doc(
    source_doc: &ChapterDocument,
    title: Option<&str>,
    output: Option<&ChapterTranslationOutput>,
) -> RenderDoc {
    let (by_block, absorbed) = anchor_translations(output);
    let translation_for = |idx: u32| by_block.get(&idx).map(|t| html(t));

    let blocks: Vec<RenderBlock> = source_doc
        .blocks
        .iter()
        .map(|block| {
            let mut rb = RenderBlock {
                idx: block.idx(),
                kind: RenderBlockKind::Paragraph,
                level: None,
                quote_group: None,
                style: None,
                asset: None,
                width: None,
                height: None,
                layout: None,
                source_html: None,
                translation_html: None,
                absorbed: false,
            };
            match block {
                DocBlock::Heading { idx, level, text } => {
                    rb.kind = RenderBlockKind::Heading;
                    rb.level = Some(*level);
                    rb.source_html = Some(html(text));
                    rb.translation_html = translation_for(*idx);
                }
                DocBlock::Paragraph {
                    idx,
                    text,
                    quote_group,
                } => {
                    rb.quote_group = *quote_group;
                    rb.source_html = visible_html(text);
                    rb.translation_html = translation_for(*idx);
                    rb.absorbed = absorbed.contains(idx);
                }
                DocBlock::SceneBreak { style, .. } => {
                    rb.kind = RenderBlockKind::SceneBreak;
                    rb.style = Some(*style);
                }
                DocBlock::Illustration {
                    idx,
                    asset,
                    width,
                    height,
                    layout,
                    caption,
                } => {
                    rb.kind = RenderBlockKind::Illustration;
                    rb.asset = Some(asset.clone());
                    rb.width = *width;
                    rb.height = *height;
                    rb.layout = Some(*layout);
                    rb.source_html = caption.as_deref().and_then(visible_html);
                    rb.translation_html = translation_for(*idx);
                }
            }
            rb
        })
        .collect();

    let translated = blocks.iter().any(|b| b.translation_html.is_some());

    let mut footnotes: BTreeMap<&str, (String, Option<String>)> = source_doc
        .footnotes
        .iter()
        .map(|(id, text)| (id.as_str(), (html(text), None)))
        .collect();
    if let Some(output) = output {
        for (id, text) in &output.footnotes {
            match footnotes.get_mut(id.as_str()) {
                Some(entry) => entry.1 = Some(html(text)),
                None => {
                    footnotes.insert(id, (String::new(), Some(html(text))));
                }
            }
        }
    }

    RenderDoc {
        schema_version: DOC_IR_SCHEMA_VERSION,
        kind: source_doc.kind,
        title: title
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned),
        translated_title: output.and_then(|o| o.translated_title.clone()),
        translated,
        blocks,
        footnotes: footnotes
            .into_iter()
            .map(|(id, (source_html, translation_html))| RenderFootnote {
                id: id.to_owned(),
                source_html,
                translation_html,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::doc_ir::{ChapterDocument, DocBlock, IllustrationLayout, SceneBreakStyle};
    use std::collections::BTreeMap;

    fn story_doc() -> ChapterDocument {
        ChapterDocument {
            schema_version: DOC_IR_SCHEMA_VERSION,
            kind: ChapterKind::Story,
            blocks: vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "第一章 起".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "段落一".into(),
                    quote_group: None,
                },
                DocBlock::SceneBreak {
                    idx: 2,
                    style: SceneBreakStyle::Ornament,
                },
                DocBlock::Paragraph {
                    idx: 3,
                    text: "段落二<sup data-fn=\"fn1\"></sup>".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 4,
                    text: "段落三".into(),
                    quote_group: Some(7),
                },
            ],
            footnotes: BTreeMap::from([("fn1".to_string(), "原注".to_string())]),
        }
    }

    fn output(
        spans: Vec<(u32, u32, Vec<&str>)>,
        footnotes: Vec<(&str, &str)>,
    ) -> ChapterTranslationOutput {
        ChapterTranslationOutput {
            schema_version: DOC_IR_SCHEMA_VERSION,
            pipeline_name: "p".into(),
            translated_title: Some("Chapter One".into()),
            spans: spans
                .into_iter()
                .map(|(s, e, outs)| translate::contract::TranslationSpan {
                    start_block: s,
                    end_block: e,
                    outputs: outs.into_iter().map(str::to_owned).collect(),
                })
                .collect(),
            footnotes: footnotes
                .into_iter()
                .map(|(i, t)| (i.to_owned(), t.to_owned()))
                .collect(),
        }
    }

    #[test]
    fn no_translation_keeps_every_source_block_in_place() {
        let doc = compose_render_doc(&story_doc(), Some("第一章 起"), None);
        assert!(!doc.translated);
        assert_eq!(doc.title.as_deref(), Some("第一章 起"));
        assert_eq!(doc.translated_title, None);
        let kinds: Vec<_> = doc.blocks.iter().map(|b| (b.kind, b.idx)).collect();
        assert_eq!(
            kinds,
            vec![
                (RenderBlockKind::Heading, 0),
                (RenderBlockKind::Paragraph, 1),
                (RenderBlockKind::SceneBreak, 2),
                (RenderBlockKind::Paragraph, 3),
                (RenderBlockKind::Paragraph, 4),
            ]
        );
        assert_eq!(doc.blocks[2].style, Some(SceneBreakStyle::Ornament));
        assert_eq!(doc.blocks[4].quote_group, Some(7));
        assert!(
            doc.blocks
                .iter()
                .all(|b| b.translation_html.is_none() && !b.absorbed)
        );
        assert_eq!(doc.footnotes.len(), 1);
        assert_eq!(doc.footnotes[0].translation_html, None);
    }

    #[test]
    fn one_to_one_spans_translate_block_by_block() {
        let out = output(
            vec![
                (0, 0, vec!["<em>Chapter One</em>"]),
                (1, 1, vec!["Para one"]),
                (3, 3, vec!["Para two<sup data-fn=\"fn1\"></sup>"]),
                (4, 4, vec!["Para three"]),
            ],
            vec![("fn1", "note one")],
        );
        let doc = compose_render_doc(&story_doc(), Some("第一章 起"), Some(&out));
        assert!(doc.translated);
        assert_eq!(doc.translated_title.as_deref(), Some("Chapter One"));
        assert_eq!(
            doc.blocks[0].translation_html.as_deref(),
            Some("<em>Chapter One</em>")
        );
        assert_eq!(doc.blocks[1].translation_html.as_deref(), Some("Para one"));
        assert_eq!(
            doc.blocks[2].translation_html, None,
            "scene break stays untouched"
        );
        assert_eq!(
            doc.blocks[3].translation_html.as_deref(),
            Some("Para two<sup data-fn=\"fn1\"></sup>")
        );
        assert_eq!(
            doc.blocks[4].translation_html.as_deref(),
            Some("Para three")
        );
        assert!(doc.blocks.iter().all(|b| !b.absorbed));
        assert_eq!(
            doc.footnotes[0].translation_html.as_deref(),
            Some("note one")
        );
    }

    #[test]
    fn merged_span_lands_on_first_block_and_absorbs_the_rest() {
        // 块 1、3、4 在不同 anchor group（中间有场景分隔 / 引文组），这里只看锚定算法本身
        let out = output(
            vec![(3, 4, vec!["merged A", "merged B", "merged C"])],
            vec![],
        );
        let doc = compose_render_doc(&story_doc(), None, Some(&out));
        assert_eq!(
            doc.blocks[3].translation_html.as_deref(),
            Some("merged A\n\nmerged B\n\nmerged C")
        );
        assert!(!doc.blocks[3].absorbed);
        assert!(doc.blocks[4].absorbed);
        assert_eq!(doc.blocks[4].translation_html, None);
        assert_eq!(
            doc.blocks[4].source_html.as_deref(),
            Some("段落三"),
            "absorbed keeps its source"
        );
    }

    #[test]
    fn split_outputs_join_on_the_single_source_block() {
        let out = output(vec![(1, 1, vec!["split A", "split B", "split C"])], vec![]);
        let doc = compose_render_doc(&story_doc(), None, Some(&out));
        assert_eq!(
            doc.blocks[1].translation_html.as_deref(),
            Some("split A\n\nsplit B\n\nsplit C")
        );
        assert!(doc.blocks.iter().all(|b| !b.absorbed));
    }

    #[test]
    fn illustration_chapter_keeps_asset_and_translates_caption() {
        let src = ChapterDocument {
            schema_version: DOC_IR_SCHEMA_VERSION,
            kind: ChapterKind::Illustration,
            blocks: vec![
                DocBlock::Illustration {
                    idx: 0,
                    asset: "asset_0001.jpg".into(),
                    width: Some(836),
                    height: Some(1176),
                    layout: IllustrationLayout::FullPage,
                    caption: Some("彩页<em>一</em>".into()),
                },
                DocBlock::Illustration {
                    idx: 1,
                    asset: "asset_0002.jpg".into(),
                    width: None,
                    height: None,
                    layout: IllustrationLayout::Block,
                    caption: None,
                },
            ],
            footnotes: BTreeMap::new(),
        };
        let doc = compose_render_doc(&src, None, None);
        assert_eq!(doc.kind, ChapterKind::Illustration);
        let ill = &doc.blocks[0];
        assert_eq!(ill.kind, RenderBlockKind::Illustration);
        assert_eq!(ill.asset.as_deref(), Some("asset_0001.jpg"));
        assert_eq!((ill.width, ill.height), (Some(836), Some(1176)));
        assert_eq!(ill.layout, Some(IllustrationLayout::FullPage));
        assert_eq!(ill.source_html.as_deref(), Some("彩页<em>一</em>"));
        assert_eq!(doc.blocks[1].source_html, None);

        let out = output(vec![(0, 0, vec!["Plate One"])], vec![]);
        let doc = compose_render_doc(&src, None, Some(&out));
        assert!(doc.translated);
        assert_eq!(doc.blocks[0].translation_html.as_deref(), Some("Plate One"));
    }

    #[test]
    fn texts_are_sanitized_to_the_micro_markup_allowlist() {
        let mut src = story_doc();
        src.blocks[1] = DocBlock::Paragraph {
            idx: 1,
            text: "a <script>alert(1)</script><b>bold</b> & <em>keep</em>".into(),
            quote_group: None,
        };
        let out = output(
            vec![(
                1,
                1,
                vec!["<iframe src=\"x\"></iframe>t & <strong>k</strong>"],
            )],
            vec![],
        );
        let doc = compose_render_doc(&src, None, Some(&out));
        // <b> 被清洗器规范成 <strong>，<script> 整棵丢弃，裸 & 转义
        assert_eq!(
            doc.blocks[1].source_html.as_deref(),
            Some("a <strong>bold</strong> &amp; <em>keep</em>")
        );
        assert_eq!(
            doc.blocks[1].translation_html.as_deref(),
            Some("t &amp; <strong>k</strong>")
        );
    }

    #[test]
    fn empty_paragraphs_have_no_source_html() {
        let mut src = story_doc();
        src.blocks[1] = DocBlock::Paragraph {
            idx: 1,
            text: "  \n ".into(),
            quote_group: None,
        };
        let doc = compose_render_doc(&src, None, None);
        assert_eq!(doc.blocks[1].source_html, None);
    }

    #[test]
    fn parse_translation_output_rejects_empty_garbage_and_foreign_schema() {
        assert_eq!(parse_translation_output(""), None);
        assert_eq!(parse_translation_output("   "), None);
        assert_eq!(parse_translation_output("{not json"), None);
        assert_eq!(
            parse_translation_output(
                "{\"schema_version\":2,\"pipeline_name\":\"p\",\"translated_title\":null,\"spans\":[]}"
            ),
            None
        );
        let ok = parse_translation_output(
            "{\"schema_version\":1,\"pipeline_name\":\"p\",\"translated_title\":\"T\",\"spans\":[{\"start_block\":0,\"end_block\":0,\"outputs\":[\"x\"]}]}",
        );
        let ok = ok.expect("valid doc parses");
        assert_eq!(ok.spans.len(), 1);
        assert_eq!(ok.footnotes.len(), 0);
    }
}
