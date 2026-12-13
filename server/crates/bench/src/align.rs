//! 原文、人工参照译文与待测译文的精确对齐模块。
//!
//! 对齐策略（由精确到兜底）：
//! 1. **小节号 1:1 精确对齐（优先）**：若原文与参照译文都包含相同数量且一一对应的小节编号
//!    （如 `# １`..`# ６` ↔ `#### 1`..`#### 6`），按小节号精确切分 `(src, ref)`，
//!    再将待测译文按小节标记或 section 边界精确映射过来，消除粗比例切分导致的误判“漏译/多译”。
//! 2. **无小节号 / 无参照译本兜底**：按 `chapter_sections`（或整章直翻文本）分组对齐，
//!    保证异世界轻小说或整章直翻流水线都能无缝进入量化裁判。

use common::splitter::slice_by_scalar_range;
use serde::{Deserialize, Serialize};

/// 一个送入裁判评分与对照展示的最小对齐评测单元。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlignedUnit {
    pub unit_idx: usize,
    /// 可读标签，如 `"小节 1"` 或 `"Section #0"` / `"整章"`
    pub label: String,
    pub chapter_idx: i64,
    pub source_text: String,
    pub reference_text: Option<String>,
    pub translation_text: String,
    pub baseline_text: Option<String>,
    /// 供精确对齐溯源的对齐方式标识（`"subsection"` / `"section"` / `"chapter"`）
    pub align_mode: String,
}

#[derive(Debug, Clone)]
pub struct RawSectionSlice {
    pub section_idx: i64,
    pub scalar_start: usize,
    pub scalar_end: usize,
    pub source_text: String,
    pub translation_text: String,
    pub baseline_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSubsection {
    pub number: usize,
    pub scalar_start: usize,
    pub scalar_end: usize,
    pub text: String,
}

/// 将全角/半角数字行（可选 `#` 前缀与空白，如 `# １`、`#### 2`、`３`）识别为小节编号。
fn parse_subsection_header_line(line: &str) -> Option<usize> {
    let trimmed = line.trim().trim_matches('\u{3000}');
    let after_hash = trimmed.trim_start_matches('#').trim().trim_matches('\u{3000}');
    if after_hash.is_empty() || after_hash.chars().count() > 3 {
        return None;
    }
    let mut normalized = String::with_capacity(after_hash.len());
    for c in after_hash.chars() {
        match c {
            '0'..='9' => normalized.push(c),
            '０'..='９' => {
                let digit = (c as u32 - '０' as u32) as u8;
                normalized.push((b'0' + digit) as char);
            }
            _ => return None,
        }
    }
    normalized.parse::<usize>().ok().filter(|n| (1..=99).contains(n))
}

/// 按小节标题行将整章切分为有序小节列表（要求至少出现 2 个严格递增的小节号，防误切普通数字）。
pub fn split_by_subsections(full_text: &str) -> Vec<ParsedSubsection> {
    let mut markers: Vec<(usize, usize)> = Vec::new(); // (number, scalar_offset)
    let mut cursor_scalar = 0usize;

    for raw_line in full_text.split_inclusive('\n') {
        let line_no_nl = raw_line.trim_end_matches(['\r', '\n']);
        if let Some(num) = parse_subsection_header_line(line_no_nl) {
            // 只接受递增序号，防止正文里偶然独立一行的年份/编号干扰
            let ok = match markers.last() {
                None => num == 1,
                Some(&(prev, _)) => num == prev + 1,
            };
            if ok {
                markers.push((num, cursor_scalar));
            }
        }
        cursor_scalar += raw_line.chars().count();
    }

    if markers.len() < 2 {
        return vec![];
    }

    let total_scalars = full_text.chars().count();
    let mut out = Vec::with_capacity(markers.len());
    for (i, &(num, start)) in markers.iter().enumerate() {
        let end = markers
            .get(i + 1)
            .map(|&(_, next_start)| next_start)
            .unwrap_or(total_scalars);
        let text = slice_by_scalar_range(full_text, start, end)
            .trim()
            .to_string();
        out.push(ParsedSubsection {
            number: num,
            scalar_start: start,
            scalar_end: end,
            text,
        });
    }
    out
}

/// 在给定文本中寻找最接近 `target_scalar` 的换行符边界（避免切断一句话）。
fn snap_to_newline(text: &str, target_scalar: usize) -> usize {
    let total = text.chars().count();
    if target_scalar == 0 || target_scalar >= total {
        return target_scalar.min(total);
    }
    let window = 120usize;
    let lo = target_scalar.saturating_sub(window);
    let hi = (target_scalar + window).min(total);
    let mut best = target_scalar;
    let mut best_dist = usize::MAX;
    for (idx, c) in text.chars().enumerate() {
        if idx < lo {
            continue;
        }
        if idx > hi {
            break;
        }
        if c == '\n' {
            let d = idx.abs_diff(target_scalar);
            if d < best_dist {
                best_dist = d;
                best = idx + 1;
            }
        }
    }
    best.min(total)
}

/// 将单个 section 的译文按小节边界（优先匹配 `# N` 标记，否则按字符比例贴近换行）切分。
fn extract_mt_for_subsection(
    sub: &ParsedSubsection,
    next_sub_num: Option<usize>,
    sections: &[RawSectionSlice],
    chapter_mt_fallback: &str,
    chapter_src_total: usize,
) -> String {
    let any_sec_mt = sections.iter().any(|s| !s.translation_text.trim().is_empty());

    // 整章直翻流水线兜底：无 section 译文时从整章 translation_text 切
    if !any_sec_mt {
        let mt_subs = split_by_subsections(chapter_mt_fallback);
        if let Some(found) = mt_subs.into_iter().find(|m| m.number == sub.number) {
            return found.text;
        }
        let mt_total = chapter_mt_fallback.chars().count();
        let st = ((sub.scalar_start as f64 / chapter_src_total.max(1) as f64) * mt_total as f64)
            .round() as usize;
        let ed = ((sub.scalar_end as f64 / chapter_src_total.max(1) as f64) * mt_total as f64)
            .round() as usize;
        let s_snap = if sub.number == 1 { 0 } else { snap_to_newline(chapter_mt_fallback, st) };
        let e_snap = if next_sub_num.is_none() {
            mt_total
        } else {
            snap_to_newline(chapter_mt_fallback, ed)
        };
        return slice_by_scalar_range(chapter_mt_fallback, s_snap, e_snap)
            .trim()
            .to_string();
    }

    // section 粒度流水线：收集与本小节有重叠的所有 section
    let mut parts: Vec<String> = Vec::new();
    for sec in sections {
        let ov_start = sec.scalar_start.max(sub.scalar_start);
        let ov_end = sec.scalar_end.min(sub.scalar_end);
        if ov_end <= ov_start {
            continue;
        }
        let sec_len = (sec.scalar_end - sec.scalar_start).max(1);
        let mt = sec.translation_text.trim();
        if mt.is_empty() {
            continue;
        }

        // 完全包含在本小节内 → 整段收入
        if sec.scalar_start >= sub.scalar_start && sec.scalar_end <= sub.scalar_end {
            parts.push(mt.to_string());
            continue;
        }

        // 跨越小节边界的 section：优先在译文里找小节号行，找不到按原文重叠比例贴换行切
        let mt_total = mt.chars().count();
        let cut_start = if sec.scalar_start < sub.scalar_start {
            find_marker_scalar_offset(mt, sub.number).unwrap_or_else(|| {
                let ratio = (ov_start - sec.scalar_start) as f64 / sec_len as f64;
                snap_to_newline(mt, (ratio * mt_total as f64).round() as usize)
            })
        } else {
            0
        };
        let cut_end = if sec.scalar_end > sub.scalar_end {
            next_sub_num
                .and_then(|n| find_marker_scalar_offset(mt, n))
                .unwrap_or_else(|| {
                    let ratio = (ov_end - sec.scalar_start) as f64 / sec_len as f64;
                    snap_to_newline(mt, (ratio * mt_total as f64).round() as usize)
                })
        } else {
            mt_total
        };
        if cut_end > cut_start {
            let piece = slice_by_scalar_range(mt, cut_start, cut_end)
                .trim()
                .to_string();
            if !piece.is_empty() {
                parts.push(piece);
            }
        }
    }
    parts.join("\n\n")
}

fn find_marker_scalar_offset(text: &str, target_num: usize) -> Option<usize> {
    let mut cursor = 0usize;
    for raw_line in text.split_inclusive('\n') {
        let line_no_nl = raw_line.trim_end_matches(['\r', '\n']);
        if parse_subsection_header_line(line_no_nl) == Some(target_num) {
            return Some(cursor);
        }
        cursor += raw_line.chars().count();
    }
    None
}

/// 对一整章执行最优对齐，返回供裁判与报告使用的 [`AlignedUnit`] 列表。
pub fn align_chapter(
    chapter_idx: i64,
    chapter_source_text: &str,
    chapter_translation_text: &str,
    reference_full_text: Option<&str>,
    sections: &[RawSectionSlice],
) -> Vec<AlignedUnit> {
    let src_subs = split_by_subsections(chapter_source_text);
    let ref_subs = reference_full_text
        .map(split_by_subsections)
        .unwrap_or_default();

    // 策略 1：原文与参照都有且小节数量一致 → 100% 精确小节 1:1 对齐
    if !src_subs.is_empty() && (ref_subs.is_empty() || src_subs.len() == ref_subs.len()) {
        let src_total = chapter_source_text.chars().count().max(1);
        let baseline_full: String = sections
            .iter()
            .filter_map(|s| s.baseline_text.as_deref())
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let baseline_sections: Vec<RawSectionSlice> = sections
            .iter()
            .map(|s| RawSectionSlice {
                section_idx: s.section_idx,
                scalar_start: s.scalar_start,
                scalar_end: s.scalar_end,
                source_text: s.source_text.clone(),
                translation_text: s.baseline_text.clone().unwrap_or_default(),
                baseline_text: None,
            })
            .collect();
        let has_baseline = !baseline_full.trim().is_empty();

        return src_subs
            .iter()
            .enumerate()
            .map(|(i, sub)| {
                let next_num = src_subs.get(i + 1).map(|n| n.number);
                let ref_text = ref_subs.get(i).map(|r| r.text.clone());
                let mt_text = extract_mt_for_subsection(
                    sub,
                    next_num,
                    sections,
                    chapter_translation_text,
                    src_total,
                );
                let base_text = if has_baseline {
                    Some(extract_mt_for_subsection(
                        sub,
                        next_num,
                        &baseline_sections,
                        &baseline_full,
                        src_total,
                    ))
                } else {
                    None
                };
                AlignedUnit {
                    unit_idx: i,
                    label: format!("小节 {}", sub.number),
                    chapter_idx,
                    source_text: sub.text.clone(),
                    reference_text: ref_text,
                    translation_text: mt_text,
                    baseline_text: base_text,
                    align_mode: "subsection".to_string(),
                }
            })
            .collect();
    }

    // 策略 2：整章直翻流水线且无小节划分 → 整章作为 1 个评测单元
    let any_sec_mt = sections.iter().any(|s| !s.translation_text.trim().is_empty());
    if !any_sec_mt && !chapter_translation_text.trim().is_empty() {
        return vec![AlignedUnit {
            unit_idx: 0,
            label: "整章".to_string(),
            chapter_idx,
            source_text: chapter_source_text.to_string(),
            reference_text: reference_full_text.map(ToString::to_string),
            translation_text: chapter_translation_text.to_string(),
            baseline_text: sections.first().and_then(|s| s.baseline_text.clone()),
            align_mode: "chapter".to_string(),
        }];
    }

    // 策略 3：按 chapter_sections 逐段输出（若带参照则按比例贴换行切片）
    let src_total = chapter_source_text.chars().count().max(1);
    let ref_total = reference_full_text
        .map(|r| r.chars().count())
        .unwrap_or(0);
    sections
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let ref_slice = reference_full_text.map(|rf| {
                let st = ((s.scalar_start as f64 / src_total as f64) * ref_total as f64).floor()
                    as usize;
                let ed =
                    ((s.scalar_end as f64 / src_total as f64) * ref_total as f64).ceil() as usize;
                slice_by_scalar_range(
                    rf,
                    snap_to_newline(rf, st),
                    snap_to_newline(rf, ed),
                )
                .trim()
                .to_string()
            });
            AlignedUnit {
                unit_idx: i,
                label: format!("Section #{}", s.section_idx),
                chapter_idx,
                source_text: s.source_text.clone(),
                reference_text: ref_slice,
                translation_text: s.translation_text.clone(),
                baseline_text: s.baseline_text.clone(),
                align_mode: "section".to_string(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_japanese_and_chinese_subsections_1_to_1() {
        let src = "巴里マカロンの謎\n# １\n第一段正文。\n# ２\n第二段正文。\n# ３\n第三段正文。\n";
        let ref_txt = "巴黎马卡龙之谜\n#### 1\n第一段参照。\n#### 2\n第二段参照。\n#### 3\n第三段参照。\n";
        let src_subs = split_by_subsections(src);
        let ref_subs = split_by_subsections(ref_txt);
        assert_eq!(src_subs.len(), 3);
        assert_eq!(ref_subs.len(), 3);
        assert_eq!(src_subs[0].number, 1);
        assert_eq!(src_subs[2].number, 3);
        assert!(src_subs[1].text.contains("第二段正文"));
        assert!(ref_subs[1].text.contains("第二段参照"));
    }

    #[test]
    fn aligns_straddling_section_by_marker() {
        let src = "# １\n前半段。\n# ２\n后半段。\n";
        let ref_txt = "#### 1\n前半参照。\n#### 2\n后半参照。\n";
        let sections = vec![RawSectionSlice {
            section_idx: 0,
            scalar_start: 0,
            scalar_end: src.chars().count(),
            source_text: src.to_string(),
            translation_text: "# 1\n前半译文。\n# 2\n后半译文。\n".to_string(),
            baseline_text: None,
        }];
        let units = align_chapter(0, src, "", Some(ref_txt), &sections);
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].align_mode, "subsection");
        assert!(units[0].translation_text.contains("前半译文"));
        assert!(!units[0].translation_text.contains("后半译文"));
        assert!(units[1].translation_text.contains("后半译文"));
        assert!(units[1].reference_text.as_deref().unwrap().contains("后半参照"));
    }
}
