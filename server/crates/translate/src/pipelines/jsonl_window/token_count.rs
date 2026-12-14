//! token 计数：切块预算的计量口径。
//!
//! `o200k` 与主流对话模型的分词一致，切块最准；`estimate` 不依赖分词表，作为离线兜底。

/// tiktoken `o200k_base` 精确计数。
pub const O200K: &str = "o200k";

/// 字符估算：中日韩及全角字符按 1 字 1 token，其余按 4 字符 1 token。
pub const ESTIMATE: &str = "estimate";

pub trait TokenCounter: Send + Sync {
    fn name(&self) -> &'static str;

    fn count(&self, text: &str) -> usize;
}

/// 按名称构造计数器；无法识别的名称回落到 `o200k`。
pub fn build_token_counter(name: &str) -> Box<dyn TokenCounter> {
    match name.trim() {
        ESTIMATE => Box::new(EstimateTokenCounter),
        _ => Box::new(O200kTokenCounter),
    }
}

struct O200kTokenCounter;

impl TokenCounter for O200kTokenCounter {
    fn name(&self) -> &'static str {
        O200K
    }

    fn count(&self, text: &str) -> usize {
        tiktoken_rs::o200k_base_singleton().count_ordinary(text)
    }
}

struct EstimateTokenCounter;

impl TokenCounter for EstimateTokenCounter {
    fn name(&self) -> &'static str {
        ESTIMATE
    }

    fn count(&self, text: &str) -> usize {
        let mut wide = 0usize;
        let mut narrow = 0usize;
        for ch in text.chars() {
            if is_wide(ch) {
                wide += 1;
            } else {
                narrow += 1;
            }
        }
        // 向上取整，保证空串计 0 而非空串至少 1
        wide + narrow.div_ceil(4)
    }
}

/// 一个字符在 o200k 下大致占满一个 token 的范围（假名、汉字、谚文、全角、CJK 标点）。
fn is_wide(ch: char) -> bool {
    matches!(
        ch,
        '\u{2E80}'..='\u{303F}'      // CJK 部首、假名、CJK 标点
        | '\u{3040}'..='\u{30FF}'
        | '\u{3100}'..='\u{33FF}'    // 谚文注音、康熙笔画、CJK 兼容
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{AC00}'..='\u{D7AF}'    // 谚文音节
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FE30}'..='\u{FE4F}'
        | '\u{FF00}'..='\u{FF60}'    // 全角形式
        | '\u{20000}'..='\u{3FFFF}'
    )
}

/// 测试用计数器：每个字符 1 token，便于直接用文本长度表达预算。
#[cfg(test)]
pub(crate) struct CharCounter;

#[cfg(test)]
impl TokenCounter for CharCounter {
    fn name(&self) -> &'static str {
        "char"
    }

    fn count(&self, text: &str) -> usize {
        text.chars().count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_selects_counter_by_name_and_falls_back_to_o200k() {
        assert_eq!(build_token_counter(ESTIMATE).name(), ESTIMATE);
        assert_eq!(build_token_counter(" estimate ").name(), ESTIMATE);
        assert_eq!(build_token_counter(O200K).name(), O200K);
        assert_eq!(build_token_counter("nonsense").name(), O200K);
    }

    #[test]
    fn o200k_counts_known_text() {
        let counter = build_token_counter(O200K);
        assert_eq!(counter.count(""), 0);
        // 与 o200k_base 的公开计数一致："hello world" 是 2 个 token
        assert_eq!(counter.count("hello world"), 2);
        assert_eq!(counter.count("hello world hello world"), 4);
    }

    #[test]
    fn estimate_counts_wide_chars_one_by_one_and_groups_narrow() {
        let counter = build_token_counter(ESTIMATE);
        assert_eq!(counter.count(""), 0);
        assert_eq!(counter.count("こんにちは"), 5);
        assert_eq!(counter.count("abcd"), 1);
        assert_eq!(counter.count("abcde"), 2);
        assert_eq!(counter.count("あabcd"), 2);
    }

    #[test]
    fn estimate_stays_close_to_o200k_on_japanese_prose() {
        let text = "「おはよう、セラ。今日は王都の市場へ行くの」「ええ、兄様。一緒に参りましょう」";
        let exact = build_token_counter(O200K).count(text);
        let rough = build_token_counter(ESTIMATE).count(text);
        let gap = rough.abs_diff(exact);
        assert!(
            gap * 10 <= exact * 6,
            "estimate {rough} drifts too far from o200k {exact}"
        );
    }
}
