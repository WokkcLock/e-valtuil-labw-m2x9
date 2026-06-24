use super::types::Segment;

/// 把 sections 按 scalar(字符) 累积到 target_size 拆成多组。
/// 单个超限的 section 单独成组。保持 idx 顺序。
pub fn split_into_segments(
    sections: &[(usize, String, String)],
    target_size: usize,
) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    let mut buf: Vec<(usize, String, String)> = Vec::new();
    let mut buf_chars: usize = 0;
    for sec in sections {
        let chars = sec.2.chars().count();
        // buf 非空 且 加入后超 target → 先 flush
        if !buf.is_empty() && buf_chars + chars > target_size {
            out.push(Segment { sections: std::mem::take(&mut buf) });
            buf_chars = 0;
        }
        buf.push(sec.clone());
        buf_chars += chars;
    }
    if !buf.is_empty() {
        out.push(Segment { sections: buf });
    }
    out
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
}
