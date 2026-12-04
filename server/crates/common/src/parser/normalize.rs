/// 文本归一化：统一换行符、压缩空白、规范化段落边界、统一引号。
/// 不改变语义，只做格式归一化。
pub fn normalize_text(raw: &str) -> String {
    let text = raw
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let lines: Vec<&str> = text.lines().map(|line| line.trim()).collect();
    let mut normalized_lines = Vec::new();
    let mut prev_blank = false;

    for line in &lines {
        // 压缩行内连续空白为单个空格
        let compressed: String = line
            .chars()
            .fold(Vec::new(), |mut acc, ch| {
                if ch == ' ' || ch == '\t' {
                    if let Some(&last) = acc.last() {
                        if last != ' ' && last != '\t' {
                            acc.push(' ');
                        }
                    }
                } else {
                    acc.push(ch);
                }
                acc
            })
            .into_iter()
            .collect();

        if compressed.is_empty() {
            if !prev_blank {
                normalized_lines.push(String::new());
            }
            prev_blank = true;
        } else {
            normalized_lines.push(unify_quotes(&compressed));
            prev_blank = false;
        }
    }

    // 去除首尾空行
    while normalized_lines.first().map_or(false, |l| l.is_empty()) {
        normalized_lines.remove(0);
    }
    while normalized_lines.last().map_or(false, |l| l.is_empty()) {
        normalized_lines.pop();
    }

    normalized_lines.join("\n")
}

/// 弯引号 → 直引号
fn unify_quotes(text: &str) -> String {
    text.replace('\u{201C}', "\"")
        .replace('\u{201D}', "\"")
        .replace('\u{2018}', "'")
        .replace('\u{2019}', "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_crlf_to_lf() {
        let input = "line1\r\nline2\r\nline3";
        assert_eq!(normalize_text(input), "line1\nline2\nline3");
    }

    #[test]
    fn test_cr_to_lf() {
        let input = "line1\rline2";
        assert_eq!(normalize_text(input), "line1\nline2");
    }

    #[test]
    fn test_compress_spaces() {
        let input = "hello   world\t\txyz";
        assert_eq!(normalize_text(input), "hello world xyz");
    }

    #[test]
    fn test_collapse_blank_lines() {
        let input = "para1\n\n\n\npara2";
        assert_eq!(normalize_text(input), "para1\n\npara2");
    }

    #[test]
    fn test_trim_lines() {
        let input = "  hello  \n  world  ";
        assert_eq!(normalize_text(input), "hello\nworld");
    }

    #[test]
    fn test_strip_leading_trailing_blanks() {
        let input = "\n\nhello\n\n";
        assert_eq!(normalize_text(input), "hello");
    }

    #[test]
    fn test_curly_quotes() {
        let input = "\u{201C}hello\u{201D} said \u{2018}world\u{2019}";
        assert_eq!(normalize_text(input), "\"hello\" said 'world'");
    }

    #[test]
    fn test_no_change_on_clean_text() {
        let input = "第一行\n第二行";
        assert_eq!(normalize_text(input), input);
    }

    #[test]
    fn test_empty_input() {
        assert_eq!(normalize_text(""), "");
        assert_eq!(normalize_text("   "), "");
        assert_eq!(normalize_text("\n\n"), "");
    }

    #[test]
    fn test_combined() {
        let input = "  hello   world  \r\n\r\n\r\n  \u{201C}quoted\u{201D}  ";
        assert_eq!(normalize_text(input), "hello world\n\n\"quoted\"");
    }
}
