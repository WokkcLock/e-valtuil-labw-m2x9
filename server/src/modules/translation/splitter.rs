/// Result of splitting text into a section
#[derive(Debug, Clone)]
pub struct SplitSection {
    pub source_start: usize,
    pub source_end: usize,
    pub source_text: String,
}

/// Split text into sections at sentence boundaries.
/// `target_chars` is the target character count (not bytes).
/// Split points only occur at sentence-ending characters.
pub fn split_by_sentences(text: &str, target_chars: usize) -> Vec<SplitSection> {
    if text.is_empty() || target_chars == 0 {
        return vec![SplitSection {
            source_start: 0,
            source_end: text.len(),
            source_text: text.to_string(),
        }];
    }

    let sentence_endings = ['。', '！', '？', '!', '?', '.'];
    let mut sections = Vec::new();
    let mut section_start = 0usize;
    let mut current_len = 0usize;

    for (byte_pos, char) in text.char_indices() {
        current_len += 1;

        if sentence_endings.contains(&char) {
            let next_pos = byte_pos + char.len_utf8();
            if current_len >= target_chars || next_pos == text.len() {
                let segment_text = text[section_start..next_pos].to_string();
                sections.push(SplitSection {
                    source_start: section_start,
                    source_end: next_pos,
                    source_text: segment_text,
                });
                section_start = next_pos;
                current_len = 0;
            }
        }
    }

    // Remaining text goes into the last section
    if section_start < text.len() {
        let segment_text = text[section_start..].to_string();
        sections.push(SplitSection {
            source_start: section_start,
            source_end: text.len(),
            source_text: segment_text,
        });
    }

    sections
}

/// Find indices of all active sections that overlap with selection [sel_start, sel_end).
/// `sections` must be sorted by source_start ascending.
pub fn find_overlapping_sections(
    sections: &[(usize, usize)], // (source_start, source_end)
    sel_start: usize,
    sel_end: usize,
) -> Vec<usize> {
    sections
        .iter()
        .enumerate()
        .filter(|&(_, &(start, end))| start < sel_end && end > sel_start)
        .map(|(i, _)| i)
        .collect()
}

/// Result of planning a split
#[derive(Debug, Clone)]
pub enum SplitPlan {
    /// Selection within a single section
    SingleSection {
        left: Option<SplitSection>,
        mid: SplitSection,
        right: Option<SplitSection>,
    },
    /// Selection spanning multiple sections
    MultiSection {
        first_left: Option<SplitSection>,
        mid: SplitSection,
        last_right: Option<SplitSection>,
        /// Number of fully-covered middle sections
        full_count: usize,
    },
}

/// Plan how to split sections given a text selection.
/// `sections` must be sorted by source_start ascending, non-overlapping.
/// `full_text` is the complete chapter source text.
pub fn plan_split(
    sections: &[(usize, usize, &str)], // (source_start, source_end, source_text)
    sel_start: usize,
    sel_end: usize,
    full_text: &str,
) -> SplitPlan {
    // Snap to valid UTF-8 boundaries
    let sel_start = full_text.floor_char_boundary(sel_start);
    let sel_end = full_text.ceil_char_boundary(sel_end.min(full_text.len()));

    let overlapping: Vec<_> = sections
        .iter()
        .enumerate()
        .filter(|&(_, &(start, end, _))| start < sel_end && end > sel_start)
        .collect();

    if overlapping.len() <= 1 {
        let &(idx, &(sec_start, sec_end, _)) = overlapping.first().unwrap_or(&(0, &(0, full_text.len(), "")));
        let _ = idx;

        let left = if sel_start > sec_start {
            Some(SplitSection {
                source_start: sec_start,
                source_end: sel_start,
                source_text: full_text[sec_start..sel_start].to_string(),
            })
        } else {
            None
        };

        let mid = SplitSection {
            source_start: sel_start,
            source_end: sel_end,
            source_text: full_text[sel_start..sel_end].to_string(),
        };

        let right = if sel_end < sec_end {
            Some(SplitSection {
                source_start: sel_end,
                source_end: sec_end,
                source_text: full_text[sel_end..sec_end].to_string(),
            })
        } else {
            None
        };

        SplitPlan::SingleSection { left, mid, right }
    } else {
        let &(_, &(first_start, first_end, _)) = overlapping.first().unwrap();
        let &(_, &(last_start, last_end, _)) = overlapping.last().unwrap();
        let _ = (first_end, last_start);

        let first_left = if sel_start > first_start {
            Some(SplitSection {
                source_start: first_start,
                source_end: sel_start,
                source_text: full_text[first_start..sel_start].to_string(),
            })
        } else {
            None
        };

        let mid = SplitSection {
            source_start: sel_start,
            source_end: sel_end,
            source_text: full_text[sel_start..sel_end].to_string(),
        };

        let last_right = if sel_end < last_end {
            Some(SplitSection {
                source_start: sel_end,
                source_end: last_end,
                source_text: full_text[sel_end..last_end].to_string(),
            })
        } else {
            None
        };

        let full_count = if overlapping.len() > 2 {
            overlapping.len() - 2
        } else {
            0
        };

        SplitPlan::MultiSection {
            first_left,
            mid,
            last_right,
            full_count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_split_basic() {
        let text = "第一句话。第二句话。第三句话。第四句话。";
        let sections = split_by_sentences(text, 10);
        assert!(!sections.is_empty());
        // All sections concatenated should equal the original text
        let joined: String = sections.iter().map(|s| s.source_text.as_str()).collect();
        assert_eq!(joined, text);
        // Each section's byte offsets should be correct
        for s in &sections {
            assert_eq!(s.source_text, text[s.source_start..s.source_end]);
        }
    }

    #[test]
    fn test_split_short_text() {
        let text = "短文本";
        let sections = split_by_sentences(text, 1200);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].source_text, "短文本");
    }

    #[test]
    fn test_split_no_sentence_endings() {
        let text = "没有句号的长文本直接作为一整个section处理";
        let sections = split_by_sentences(text, 5);
        assert_eq!(sections.len(), 1);
    }

    #[test]
    fn test_find_overlapping() {
        let sections = vec![(0, 100), (100, 200), (200, 300)];
        let result = find_overlapping_sections(&sections, 50, 150);
        assert_eq!(result, vec![0, 1]);
    }

    #[test]
    fn test_find_overlapping_single() {
        let sections = vec![(0, 100), (100, 200)];
        let result = find_overlapping_sections(&sections, 30, 80);
        assert_eq!(result, vec![0]);
    }
}
