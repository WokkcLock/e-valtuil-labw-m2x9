use super::types::Segment;

/// 按 scalar(字符数) 累积到 target_size 拆成多组。核心规则（bootstrap 与翻译共用）：
/// - buf 非空且加入后超 target → 先 flush 当前组，再开新组
/// - 单个 section 超限自然单独成组（buf 空时不触发 flush，直接落入）
/// - 保持输入顺序
///
/// 调用方按需把每组的 `&T` 序列适配成各自输出形态（Segment 保留 per-section、
/// ChapterSegment 拼接 text + 收集 ids）。
pub fn group_by_scalar<T, F>(sections: &[T], target_size: usize, char_count: F) -> Vec<Vec<&T>>
where
    F: Fn(&T) -> usize,
{
    let mut groups: Vec<Vec<&T>> = Vec::new();
    let mut buf: Vec<&T> = Vec::new();
    let mut buf_chars: usize = 0;
    for sec in sections {
        let chars = char_count(sec);
        if !buf.is_empty() && buf_chars + chars > target_size {
            groups.push(std::mem::take(&mut buf));
            buf_chars = 0;
        }
        buf.push(sec);
        buf_chars += chars;
    }
    if !buf.is_empty() {
        groups.push(buf);
    }
    groups
}

/// 翻译段拆分：sections 按 scalar 累积，保留每个 section 的 (idx, id, text)
/// 用于 per-section 输出对齐。薄包装于 [group_by_scalar]。
pub fn split_into_segments(
    sections: &[(usize, String, String)],
    target_size: usize,
) -> Vec<Segment> {
    group_by_scalar(sections, target_size, |(_, _, text)| text.chars().count())
        .into_iter()
        .map(|group| Segment {
            sections: group.into_iter().cloned().collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sec(idx: usize, id: &str, chars: usize) -> (usize, String, String) {
        (idx, id.into(), "あ".repeat(chars))
    }

    #[test]
    fn split_basic_accumulation() {
        // 每个 400 字，target 1000 → 前两个合并(800)，第三个单独(400)
        let sections = vec![sec(0, "s0", 400), sec(1, "s1", 400), sec(2, "s2", 400)];
        let segs = split_into_segments(&sections, 1000);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].sections.len(), 2); // s0+s1
        assert_eq!(segs[1].sections.len(), 1); // s2
    }

    #[test]
    fn split_single_oversized_alone() {
        // 单个超过 target 也单独成组
        let sections = vec![sec(0, "s0", 2000)];
        let segs = split_into_segments(&sections, 1000);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].sections.len(), 1);
    }

    #[test]
    fn split_preserves_idx_order() {
        let sections = vec![sec(0, "s0", 100), sec(1, "s1", 100)];
        let segs = split_into_segments(&sections, 1000);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].sections[0].0, 0);
        assert_eq!(segs[0].sections[1].0, 1);
    }

    #[test]
    fn group_by_scalar_oversized_alone() {
        // bootstrap get_segments 依赖的语义：单个超限元素自然单独成组，
        // 不与相邻合并。验证去掉 bootstrap 冗余 oversized 分支后行为等价。
        let items = vec![
            ("a".to_string(), "x".repeat(500)),
            ("b".to_string(), "y".repeat(2000)), // 超限
            ("c".to_string(), "z".repeat(500)),
        ];
        let groups = group_by_scalar(&items, 1000, |(_, t)| t.chars().count());
        assert_eq!(groups.len(), 3, "超限元素应单独成组");
        assert_eq!(groups[1].len(), 1);
        assert_eq!(groups[1][0].0, "b");
    }
}
