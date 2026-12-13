pub mod markup;

use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};

pub use markup::{is_safe_fn_id, sanitize_micro_markup, strip_micro_markup};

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

fn clean_block_plain_piece(raw: &str) -> Option<String> {
    let plain = strip_micro_markup(raw);
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.contains(['\r', '\n']) {
        return Some(trimmed.to_string());
    }
    let mut collapsed = String::with_capacity(trimmed.len());
    let mut prev_newline = false;
    for ch in trimmed.chars() {
        if matches!(ch, '\r' | '\n') {
            if !prev_newline {
                collapsed.push(' ');
                prev_newline = true;
            }
        } else {
            prev_newline = false;
            collapsed.push(ch);
        }
    }
    let final_trimmed = collapsed.trim();
    if final_trimmed.is_empty() {
        None
    } else if final_trimmed.len() == collapsed.len() {
        Some(collapsed)
    } else {
        Some(final_trimmed.to_string())
    }
}

impl ChapterDocument {
    pub fn new(
        kind: ChapterKind,
        blocks: Vec<DocBlock>,
        footnotes: BTreeMap<String, String>,
    ) -> Self {
        Self {
            schema_version: DOC_IR_SCHEMA_VERSION,
            kind,
            blocks,
            footnotes,
        }
    }

    pub fn validate_invariants(&self) -> Result<(), String> {
        if self.schema_version != DOC_IR_SCHEMA_VERSION {
            return Err(format!(
                "unsupported schema_version: {}",
                self.schema_version
            ));
        }
        for (i, block) in self.blocks.iter().enumerate() {
            let expected_idx =
                u32::try_from(i).map_err(|_| format!("block index overflow at position {}", i))?;
            if block.idx() != expected_idx {
                return Err(format!(
                    "non-monotonic block idx at position {}: got {}",
                    i,
                    block.idx()
                ));
            }
            match block {
                DocBlock::Heading { level, .. } => {
                    if !(1..=6).contains(level) {
                        return Err(format!("invalid heading level {} at block {}", level, i));
                    }
                }
                DocBlock::Illustration {
                    asset,
                    width,
                    height,
                    ..
                } => {
                    if asset.trim().is_empty() {
                        return Err(format!("empty illustration asset at block {}", i));
                    }
                    if *width == Some(0) || *height == Some(0) {
                        return Err(format!(
                            "zero illustration dimension at block {}: width={:?}, height={:?}",
                            i, width, height
                        ));
                    }
                }
                DocBlock::Paragraph { .. } | DocBlock::SceneBreak { .. } => {}
            }
        }
        for fn_id in self.footnotes.keys() {
            if !markup::is_safe_fn_id(fn_id) {
                return Err(format!("invalid footnote id: {:?}", fn_id));
            }
        }
        Ok(())
    }

    /// 按 `blocks` 切片顺序迭代所有非空可翻译纯文本块（内部 `\r` / `\n` 折叠为空格并 trim）。
    fn iter_plain_pieces(&self) -> impl Iterator<Item = (u32, String)> + '_ {
        self.blocks.iter().filter_map(|block| {
            let raw = match block {
                DocBlock::Heading { text, .. } => Some(text.as_str()),
                DocBlock::Paragraph { text, .. } => Some(text.as_str()),
                DocBlock::Illustration {
                    caption: Some(cap), ..
                } => Some(cap.as_str()),
                _ => None,
            }?;
            clean_block_plain_piece(raw).map(|piece| (block.idx(), piece))
        })
    }

    /// 返回每个可翻译文本块在 `to_plain_text()` 中的精确 Unicode scalar 区间 `[start, end)` 与剥离微标记后的纯文本。
    pub fn block_plain_offsets(&self) -> BTreeMap<u32, (usize, usize, String)> {
        let mut map = BTreeMap::new();
        let mut cursor = 0usize;
        let mut first = true;

        for (idx, piece) in self.iter_plain_pieces() {
            if !first {
                cursor += 1; // '\n' 分隔符
            }
            first = false;
            let len = piece.chars().count();
            map.insert(idx, (cursor, cursor + len, piece));
            cursor += len;
        }
        map
    }

    pub fn to_plain_text(&self) -> String {
        let mut out = String::new();
        for (_, piece) in self.iter_plain_pieces() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&piece);
        }
        out
    }

    /// 兼容存量 `source_doc_json == ""` 的老数据库记录：按非空行构造块列表。
    /// 若首个非空行与非空 `title.map(str::trim)` 相等，则将其生成为 `Heading { idx: 0, level: 1 }`。
    pub fn from_legacy_plain_text(title: Option<&str>, text: &str) -> Self {
        let trimmed_title = title.map(str::trim).filter(|t| !t.is_empty());
        let mut blocks = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let idx = u32::try_from(blocks.len()).unwrap_or(u32::MAX);
            let escaped = markup::escape_html_text(trimmed);
            if idx == 0 && trimmed_title == Some(trimmed) {
                blocks.push(DocBlock::Heading {
                    idx,
                    level: 1,
                    text: escaped,
                });
            } else {
                blocks.push(DocBlock::Paragraph {
                    idx,
                    text: escaped,
                    quote_group: None,
                });
            }
        }
        Self::new(ChapterKind::Story, blocks, BTreeMap::new())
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
                DocBlock::Illustration {
                    idx: 4,
                    asset: "asset_0002.jpg".into(),
                    width: None,
                    height: None,
                    layout: IllustrationLayout::Block,
                    caption: Some("<em>挿絵</em>キャプション".into()),
                },
                DocBlock::Paragraph {
                    idx: 5,
                    text: "<em>放課後</em>のマカロン。".into(),
                    quote_group: Some(1),
                },
            ],
            BTreeMap::new(),
        );
        doc.validate_invariants().expect("valid doc");
        let full = doc.to_plain_text();
        assert_eq!(full, "１\n「超電磁砲」\n挿絵キャプション\n放課後のマカロン。");

        let offsets = doc.block_plain_offsets();
        assert_eq!(offsets.len(), 4);
        let chars: Vec<char> = full.chars().collect();
        for (_, (start, end, piece)) in offsets {
            let sliced: String = chars[start..end].iter().collect();
            assert_eq!(sliced, piece);
        }
    }

    #[test]
    fn internal_newlines_collapse_to_spaces_keeping_newline_as_strict_block_separator() {
        let doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 2,
                    text: "  第一章\n開幕  ".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "Line A\r\nLine B\n\nLine C".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        let full = doc.to_plain_text();
        assert_eq!(full, "第一章 開幕\nLine A Line B Line C");
        assert_eq!(full.matches('\n').count(), 1);

        let offsets = doc.block_plain_offsets();
        let chars: Vec<char> = full.chars().collect();
        for (_, (start, end, piece)) in offsets {
            let sliced: String = chars[start..end].iter().collect();
            assert_eq!(sliced, piece);
        }
    }

    #[test]
    fn legacy_plain_text_roundtrips_paragraphs_and_promotes_matching_title() {
        let doc = ChapterDocument::from_legacy_plain_text(
            Some("序章"),
            "第一段\n\n第二段 3 < 5 & 7 > 2",
        );
        doc.validate_invariants().unwrap();
        assert_eq!(doc.blocks.len(), 2);
        assert!(matches!(doc.blocks[0], DocBlock::Paragraph { idx: 0, .. }));
        assert_eq!(doc.to_plain_text(), "第一段\n第二段 3 < 5 & 7 > 2");

        let titled = ChapterDocument::from_legacy_plain_text(
            Some("  序章  "),
            "\n 序章 \n\n第一段\n序章",
        );
        titled.validate_invariants().unwrap();
        assert_eq!(titled.blocks.len(), 3);
        assert_eq!(
            titled.blocks[0],
            DocBlock::Heading {
                idx: 0,
                level: 1,
                text: "序章".into(),
            }
        );
        assert!(matches!(
            titled.blocks[2],
            DocBlock::Paragraph { idx: 2, .. }
        ));
        assert_eq!(titled.to_plain_text(), "序章\n第一段\n序章");

        let escaped_title =
            ChapterDocument::from_legacy_plain_text(Some("3 < 5"), "3 < 5\n正文");
        escaped_title.validate_invariants().unwrap();
        assert_eq!(
            escaped_title.blocks[0],
            DocBlock::Heading {
                idx: 0,
                level: 1,
                text: "3 &lt; 5".into(),
            }
        );
        assert_eq!(escaped_title.to_plain_text(), "3 < 5\n正文");

        let blank_title = ChapterDocument::from_legacy_plain_text(Some("   "), "正文");
        assert!(matches!(
            blank_title.blocks[0],
            DocBlock::Paragraph { idx: 0, .. }
        ));

        let empty_legacy = ChapterDocument::from_legacy_plain_text(None, " \n\r\n\t ");
        empty_legacy.validate_invariants().unwrap();
        assert!(empty_legacy.blocks.is_empty());
        assert_eq!(empty_legacy.to_plain_text(), "");
        assert!(empty_legacy.block_plain_offsets().is_empty());
    }

    #[test]
    fn empty_and_whitespace_or_markup_only_blocks_are_skipped_cleanly() {
        let empty_doc = ChapterDocument::new(ChapterKind::Meta, vec![], BTreeMap::new());
        empty_doc.validate_invariants().unwrap();
        assert_eq!(empty_doc.to_plain_text(), "");
        assert!(empty_doc.block_plain_offsets().is_empty());

        let doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "   \n\t  ".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "<em>   </em>".into(),
                    quote_group: None,
                },
                DocBlock::Heading {
                    idx: 2,
                    level: 1,
                    text: "第一章".into(),
                },
                DocBlock::Heading {
                    idx: 3,
                    level: 2,
                    text: "<ruby><rt>   </rt></ruby>".into(),
                },
                DocBlock::Illustration {
                    idx: 4,
                    asset: "fig1.png".into(),
                    width: Some(800),
                    height: Some(600),
                    layout: IllustrationLayout::Block,
                    caption: Some("<strong>\n\t</strong>".into()),
                },
                DocBlock::Paragraph {
                    idx: 5,
                    text: "正文".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        doc.validate_invariants().unwrap();

        let full = doc.to_plain_text();
        assert_eq!(full, "第一章\n正文");

        let offsets = doc.block_plain_offsets();
        assert_eq!(offsets.len(), 2);
        assert_eq!(offsets.get(&2), Some(&(0, 3, "第一章".to_string())));
        assert_eq!(offsets.get(&5), Some(&(4, 6, "正文".to_string())));
        let chars: Vec<char> = full.chars().collect();
        for (_, (start, end, piece)) in offsets {
            let sliced: String = chars[start..end].iter().collect();
            assert_eq!(sliced, piece);
        }
    }

    #[test]
    fn validate_invariants_rejects_bad_idx_heading_illustration_and_footnotes() {
        let mut bad_schema = ChapterDocument::new(ChapterKind::Meta, vec![], BTreeMap::new());
        bad_schema.schema_version = 2;
        assert!(
            bad_schema
                .validate_invariants()
                .unwrap_err()
                .contains("unsupported schema_version")
        );

        let non_monotonic = ChapterDocument::new(
            ChapterKind::Story,
            vec![
                DocBlock::Paragraph {
                    idx: 0,
                    text: "A".into(),
                    quote_group: None,
                },
                DocBlock::Paragraph {
                    idx: 2,
                    text: "B".into(),
                    quote_group: None,
                },
            ],
            BTreeMap::new(),
        );
        assert!(
            non_monotonic
                .validate_invariants()
                .unwrap_err()
                .contains("non-monotonic block idx")
        );

        for bad_level in [0u8, 7u8] {
            let bad_heading = ChapterDocument::new(
                ChapterKind::Story,
                vec![DocBlock::Heading {
                    idx: 0,
                    level: bad_level,
                    text: "Title".into(),
                }],
                BTreeMap::new(),
            );
            assert!(
                bad_heading
                    .validate_invariants()
                    .unwrap_err()
                    .contains("invalid heading level")
            );
        }

        let empty_asset = ChapterDocument::new(
            ChapterKind::Illustration,
            vec![DocBlock::Illustration {
                idx: 0,
                asset: "   ".into(),
                width: Some(100),
                height: Some(200),
                layout: IllustrationLayout::FullPage,
                caption: None,
            }],
            BTreeMap::new(),
        );
        assert!(
            empty_asset
                .validate_invariants()
                .unwrap_err()
                .contains("empty illustration asset")
        );

        for (w, h) in [(Some(0), Some(100)), (Some(100), Some(0))] {
            let zero_dim = ChapterDocument::new(
                ChapterKind::Illustration,
                vec![DocBlock::Illustration {
                    idx: 0,
                    asset: "a.jpg".into(),
                    width: w,
                    height: h,
                    layout: IllustrationLayout::Block,
                    caption: None,
                }],
                BTreeMap::new(),
            );
            assert!(
                zero_dim
                    .validate_invariants()
                    .unwrap_err()
                    .contains("zero illustration dimension")
            );
        }

        let mut bad_fn = BTreeMap::new();
        bad_fn.insert("bad id!".into(), "note".into());
        let bad_footnotes = ChapterDocument::new(ChapterKind::Story, vec![], bad_fn);
        assert!(
            bad_footnotes
                .validate_invariants()
                .unwrap_err()
                .contains("invalid footnote id")
        );

        for invalid_key in [String::new(), "a".repeat(65)] {
            let mut invalid_fn = BTreeMap::new();
            invalid_fn.insert(invalid_key, "note".into());
            let doc = ChapterDocument::new(ChapterKind::Story, vec![], invalid_fn);
            assert!(
                doc.validate_invariants()
                    .unwrap_err()
                    .contains("invalid footnote id")
            );
        }

        let mut good_fn = BTreeMap::new();
        good_fn.insert("fn_1-a:b.2".into(), "note".into());
        good_fn.insert("f".repeat(64), "max len note".into());
        let good_footnotes = ChapterDocument::new(ChapterKind::Story, vec![], good_fn);
        good_footnotes.validate_invariants().expect("valid fn id");
    }

    #[test]
    fn serde_json_wire_format_matches_spec() {
        assert_eq!(ChapterKind::Illustration.as_str(), "illustration");
        assert_eq!(ChapterKind::Meta.as_str(), "meta");
        assert_eq!(ChapterKind::Story.as_str(), "story");

        let doc = ChapterDocument::new(
            ChapterKind::Story,
            vec![DocBlock::Paragraph {
                idx: 0,
                text: "Hello".into(),
                quote_group: None,
            }],
            BTreeMap::new(),
        );
        let json = serde_json::to_string(&doc).unwrap();
        assert!(json.contains(r#""kind":"story""#));
        assert!(json.contains(r#""type":"paragraph""#));
        assert!(!json.contains("quote_group"));
        assert!(!json.contains("footnotes"));
        let decoded: ChapterDocument = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, doc);
    }
}
