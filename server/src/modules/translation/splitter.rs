/// Result of splitting text into a section
#[derive(Debug, Clone)]
pub struct SplitSection {
    /// Unicode scalar start offset in chapter text
    pub source_text_scalar_start: usize,
    /// Unicode scalar end offset in chapter text
    pub source_text_scalar_end: usize,
    pub source_text: String,
}

pub fn count_unicode_scalars(text: &str) -> usize {
    text.chars().count()
}

pub fn scalar_offset_to_byte_index(text: &str, scalar_offset: usize) -> usize {
    if scalar_offset == 0 {
        return 0;
    }

    let mut seen = 0usize;
    for (byte_idx, _) in text.char_indices() {
        if seen == scalar_offset {
            return byte_idx;
        }
        seen += 1;
    }

    text.len()
}

pub fn slice_by_scalar_range(text: &str, start_scalar: usize, end_scalar: usize) -> String {
    let total = count_unicode_scalars(text);
    let start = start_scalar.min(total);
    let end = end_scalar.min(total).max(start);
    let start_byte = scalar_offset_to_byte_index(text, start);
    let end_byte = scalar_offset_to_byte_index(text, end);
    text[start_byte..end_byte].to_string()
}

/// 将文本按句子边界切分为多个段落。
/// `target_scalar_count` 是目标 Unicode scalar 数量，不是 UTF-8 字节数。
/// 仅在句末标点处切分，避免切断句子。
pub fn split_by_sentences(text: &str, target_scalar_count: usize) -> Vec<SplitSection> {
    let total_scalars = count_unicode_scalars(text);
    // 空文本或目标为 0 时，整体作为一个段落返回
    if text.is_empty() || target_scalar_count == 0 {
        return vec![SplitSection {
            source_text_scalar_start: 0,
            source_text_scalar_end: total_scalars,
            source_text: text.to_string(),
        }];
    }

    // 句末标点：中日文和英文的句号、叹号、问号
    let sentence_endings = ['。', '！', '？', '!', '?', '.'];
    let mut sections = Vec::new();
    let mut section_start_scalar = 0usize; // 当前段落起始 Unicode scalar 偏移
    let mut section_start_byte = 0usize; // 当前段落起始字节偏移
    let mut current_scalar_count = 0usize; // 当前段落已累积的 Unicode scalar 数

    for (scalar_idx, (byte_pos, ch)) in text.char_indices().enumerate() {
        current_scalar_count += 1;
        let end_scalar = scalar_idx + 1;

        // 遇到句末标点时判断是否需要切分
        if sentence_endings.contains(&ch) {
            let next_bytes_pos = byte_pos + ch.len_utf8();
            // 已达到目标字符数，或者已到文本末尾 → 在此切分
            if current_scalar_count >= target_scalar_count || next_bytes_pos == text.len() {
                let segment_text = text[section_start_byte..next_bytes_pos].to_string();
                sections.push(SplitSection {
                    source_text_scalar_start: section_start_scalar,
                    source_text_scalar_end: end_scalar,
                    source_text: segment_text,
                });
                section_start_scalar = end_scalar;
                section_start_byte = next_bytes_pos;
                current_scalar_count = 0;
            }
        }
    }

    // 剩余文本（末尾没有句末标点的部分）归入最后一个段落
    if section_start_scalar < total_scalars {
        let segment_text = text[section_start_byte..].to_string();
        sections.push(SplitSection {
            source_text_scalar_start: section_start_scalar,
            source_text_scalar_end: total_scalars,
            source_text: segment_text,
        });
    }

    sections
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
        // Each section's char offsets should be correct
        for s in &sections {
            assert_eq!(
                s.source_text,
                slice_by_scalar_range(text, s.source_text_scalar_start, s.source_text_scalar_end)
            );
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
    fn test_split_unicode_offsets() {
        let text = "你a好。b。";
        let sections = split_by_sentences(text, 3);
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].source_text_scalar_start, 0);
        assert_eq!(sections[0].source_text_scalar_end, 4);
        assert_eq!(sections[0].source_text, "你a好。");
        assert_eq!(sections[1].source_text_scalar_start, 4);
        assert_eq!(sections[1].source_text_scalar_end, 6);
        assert_eq!(sections[1].source_text, "b。");
    }
}
