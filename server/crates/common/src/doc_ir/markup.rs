use scraper::{ElementRef, Html, Node};

fn push_escaped_html_text(out: &mut String, raw: &str) {
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

/// HTML 文本基础转义（`&` / `<` / `>`）
pub fn escape_html_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    push_escaped_html_text(&mut out, raw);
    out
}

fn push_escaped_html_attr(out: &mut String, raw: &str) {
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
}

/// HTML 属性值单趟转义（`&` / `<` / `>` / `"` / `'`）
pub fn escape_html_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    push_escaped_html_attr(&mut out, raw);
    out
}

/// 校验脚注 ID 是否合法：非空、不超过 64 字节且仅含 ASCII 字母数字及 `_` / `-` / `:` / `.`。
pub fn is_safe_fn_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
}

enum SanitizeClose {
    None,
    Static(&'static str),
    ExitRt,
    FinishRuby,
}

#[derive(Default)]
struct RubyAcc {
    base_markup: String,
    base_plain: String,
    rt_plain: String,
    in_rt: bool,
}

/// 清洗行内微标记字符串，仅允许闭合合法的 4 类白名单标签：
/// `<em>...</em>`、`<strong>...</strong>`、`<ruby>...<rt>...</rt></ruby>`、`<sup data-fn="ID">...</sup>`。
/// `<script>` / `<style>` / `<rp>` 与孤立 `<rt>` 整棵子树丢弃；其他未知标签剥离外壳保留内部文字；裸 `<` / `>` / `&` 安全转义。
/// 全程采用显式堆栈迭代遍历，防止病态深层嵌套触发线程栈溢出。
pub fn sanitize_micro_markup(input: &str) -> String {
    if !input
        .bytes()
        .any(|b| matches!(b, b'<' | b'>' | b'&' | b'\r' | 0))
    {
        return input.to_string();
    }
    let fragment = Html::parse_fragment(input);
    let mut out = String::with_capacity(input.len());
    let mut ruby_state: Option<RubyAcc> = None;
    let mut stack = vec![(fragment.root_element().children(), SanitizeClose::None)];

    while let Some((children, _)) = stack.last_mut() {
        if let Some(child) = children.next() {
            match child.value() {
                Node::Text(t) => {
                    if let Some(ruby) = ruby_state.as_mut() {
                        if ruby.in_rt {
                            ruby.rt_plain.push_str(t);
                        } else {
                            ruby.base_plain.push_str(t);
                            push_escaped_html_text(&mut ruby.base_markup, t);
                        }
                    } else {
                        push_escaped_html_text(&mut out, t);
                    }
                }
                Node::Element(el) => {
                    let Some(el_ref) = ElementRef::wrap(child) else {
                        continue;
                    };
                    let tag = el.name();
                    if matches!(tag, "script" | "style" | "rp") {
                        continue;
                    }
                    if ruby_state.as_ref().is_some_and(|r| r.in_rt) {
                        stack.push((el_ref.children(), SanitizeClose::None));
                        continue;
                    }
                    match tag {
                        "rt" => {
                            if let Some(ruby) = ruby_state.as_mut() {
                                ruby.in_rt = true;
                                stack.push((el_ref.children(), SanitizeClose::ExitRt));
                            }
                            // 孤立 `<rt>`（不在 `<ruby>` 内）直接整棵丢弃
                        }
                        "ruby" => {
                            if ruby_state.is_some() {
                                // 嵌套 `<ruby>` 剥离外壳，汇入外层 ruby base
                                stack.push((el_ref.children(), SanitizeClose::None));
                            } else {
                                ruby_state = Some(RubyAcc::default());
                                stack.push((el_ref.children(), SanitizeClose::FinishRuby));
                            }
                        }
                        "em" | "i" => {
                            let target = ruby_state
                                .as_mut()
                                .map(|r| &mut r.base_markup)
                                .unwrap_or(&mut out);
                            target.push_str("<em>");
                            stack.push((el_ref.children(), SanitizeClose::Static("</em>")));
                        }
                        "strong" | "b" => {
                            let target = ruby_state
                                .as_mut()
                                .map(|r| &mut r.base_markup)
                                .unwrap_or(&mut out);
                            target.push_str("<strong>");
                            stack.push((el_ref.children(), SanitizeClose::Static("</strong>")));
                        }
                        "sup" => {
                            if let Some(fn_id) = el.attr("data-fn").filter(|id| is_safe_fn_id(id)) {
                                let target = ruby_state
                                    .as_mut()
                                    .map(|r| &mut r.base_markup)
                                    .unwrap_or(&mut out);
                                target.push_str("<sup data-fn=\"");
                                push_escaped_html_attr(target, fn_id);
                                target.push_str("\">");
                                stack.push((el_ref.children(), SanitizeClose::Static("</sup>")));
                            } else {
                                stack.push((el_ref.children(), SanitizeClose::None));
                            }
                        }
                        _ => {
                            stack.push((el_ref.children(), SanitizeClose::None));
                        }
                    }
                }
                _ => {}
            }
        } else if let Some((_, close_action)) = stack.pop() {
            match close_action {
                SanitizeClose::None => {}
                SanitizeClose::Static(closing) => {
                    let target = ruby_state
                        .as_mut()
                        .map(|r| &mut r.base_markup)
                        .unwrap_or(&mut out);
                    target.push_str(closing);
                }
                SanitizeClose::ExitRt => {
                    if let Some(ruby) = ruby_state.as_mut() {
                        ruby.in_rt = false;
                    }
                }
                SanitizeClose::FinishRuby => {
                    if let Some(ruby) = ruby_state.take() {
                        let base_has_text = !ruby.base_plain.trim().is_empty();
                        let rt_trimmed = ruby.rt_plain.trim();
                        if base_has_text && !rt_trimmed.is_empty() {
                            out.push_str("<ruby>");
                            out.push_str(&ruby.base_markup);
                            out.push_str("<rt>");
                            push_escaped_html_text(&mut out, rt_trimmed);
                            out.push_str("</rt></ruby>");
                        } else if base_has_text {
                            out.push_str(&ruby.base_markup);
                        } else if !rt_trimmed.is_empty() {
                            push_escaped_html_text(&mut out, rt_trimmed);
                        } else {
                            out.push_str(&ruby.base_plain);
                        }
                    }
                }
            }
        }
    }

    out
}

enum PlainClose {
    None,
    ExitRt,
    FinishRuby,
}

#[derive(Default)]
struct PlainRubyAcc {
    base_plain: String,
    rt_plain: String,
    in_rt: bool,
}

/// 剥离所有微标记产出纯文本；其中 `<ruby>基字<rt>注音</rt></ruby>` 统一仅保留 `基字`
/// （若 `<ruby>` 基字为空但 `<rt>` 非空，则回退保留 `<rt>` 文本，与 `sanitize_micro_markup` 严格一致）。
/// 全程采用显式堆栈迭代遍历。
pub fn strip_micro_markup(input: &str) -> String {
    if !input
        .bytes()
        .any(|b| matches!(b, b'<' | b'&' | b'\r' | 0))
    {
        return input.to_string();
    }
    let fragment = Html::parse_fragment(input);
    let mut out = String::with_capacity(input.len());
    let mut ruby_state: Option<PlainRubyAcc> = None;
    let mut stack = vec![(fragment.root_element().children(), PlainClose::None)];

    while let Some((children, _)) = stack.last_mut() {
        if let Some(child) = children.next() {
            match child.value() {
                Node::Text(t) => {
                    if let Some(ruby) = ruby_state.as_mut() {
                        if ruby.in_rt {
                            ruby.rt_plain.push_str(t);
                        } else {
                            ruby.base_plain.push_str(t);
                        }
                    } else {
                        out.push_str(t);
                    }
                }
                Node::Element(el) => {
                    let Some(el_ref) = ElementRef::wrap(child) else {
                        continue;
                    };
                    let tag = el.name();
                    if matches!(tag, "script" | "style" | "rp") {
                        continue;
                    }
                    if ruby_state.as_ref().is_some_and(|r| r.in_rt) {
                        stack.push((el_ref.children(), PlainClose::None));
                        continue;
                    }
                    match tag {
                        "rt" => {
                            if let Some(ruby) = ruby_state.as_mut() {
                                ruby.in_rt = true;
                                stack.push((el_ref.children(), PlainClose::ExitRt));
                            }
                        }
                        "ruby" => {
                            if ruby_state.is_some() {
                                stack.push((el_ref.children(), PlainClose::None));
                            } else {
                                ruby_state = Some(PlainRubyAcc::default());
                                stack.push((el_ref.children(), PlainClose::FinishRuby));
                            }
                        }
                        _ => {
                            stack.push((el_ref.children(), PlainClose::None));
                        }
                    }
                }
                _ => {}
            }
        } else if let Some((_, close_action)) = stack.pop() {
            match close_action {
                PlainClose::None => {}
                PlainClose::ExitRt => {
                    if let Some(ruby) = ruby_state.as_mut() {
                        ruby.in_rt = false;
                    }
                }
                PlainClose::FinishRuby => {
                    if let Some(ruby) = ruby_state.take() {
                        let rt_trimmed = ruby.rt_plain.trim();
                        if !ruby.base_plain.trim().is_empty() {
                            out.push_str(&ruby.base_plain);
                        } else if !rt_trimmed.is_empty() {
                            out.push_str(rt_trimmed);
                        } else {
                            out.push_str(&ruby.base_plain);
                        }
                    }
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_keeps_whitelisted_tags_and_strips_unknown() {
        let raw = r#"信上<em>只</em>写了<strong>一句</strong><span class="bad">秘密</span><ruby>超電磁砲<rp>(</rp><rt>レールガン</rt><rp>)</rp></ruby><sup data-fn="fn1">[1]</sup>。"#;
        let clean = sanitize_micro_markup(raw);
        assert_eq!(
            clean,
            r#"信上<em>只</em>写了<strong>一句</strong>秘密<ruby>超電磁砲<rt>レールガン</rt></ruby><sup data-fn="fn1">[1]</sup>。"#
        );
    }

    #[test]
    fn sanitize_strips_attributes_from_whitelisted_tags() {
        let raw = r#"<em onclick="alert(1)" class="x">強調</em><strong style="color:red">太字</strong><ruby id="r">漢<rt data-x="1">かん</rt></ruby><sup data-fn="fn_1" onclick="bad()">[1]</sup>"#;
        assert_eq!(
            sanitize_micro_markup(raw),
            r#"<em>強調</em><strong>太字</strong><ruby>漢<rt>かん</rt></ruby><sup data-fn="fn_1">[1]</sup>"#
        );
    }

    #[test]
    fn sanitize_escapes_unclosed_or_malicious_tags() {
        let raw = r#"3 < 5 且 <script>alert(1)</script><style>.x{}</style> 以及未闭合 <em>强调"#;
        let clean = sanitize_micro_markup(raw);
        assert!(!clean.contains("<script"));
        assert!(!clean.contains("<style"));
        assert_eq!(clean, "3 &lt; 5 且  以及未闭合 <em>强调</em>");
    }

    #[test]
    fn sanitize_avoids_double_escaping_entities_and_guards_fast_path() {
        assert_eq!(sanitize_micro_markup("A &amp; B"), "A &amp; B");
        assert_eq!(sanitize_micro_markup("A & B"), "A &amp; B");
        assert_eq!(sanitize_micro_markup("a > b"), "a &gt; b");
        assert_eq!(sanitize_micro_markup("plain text"), "plain text");
        assert_eq!(sanitize_micro_markup("line1\r\nline2"), "line1\nline2");
        assert_eq!(strip_micro_markup("line1\r\nline2"), "line1\nline2");
        assert_eq!(sanitize_micro_markup("line1\rline2"), "line1\nline2");
        assert_eq!(strip_micro_markup("line1\rline2"), "line1\nline2");
        // HTML5 body mode drops U+0000 NULL; fast-path guard preserves exact parity with tagged input
        assert_eq!(sanitize_micro_markup("a\0b"), "ab");
        assert_eq!(sanitize_micro_markup("<em>a\0b</em>"), "<em>ab</em>");
        assert_eq!(strip_micro_markup("a\0b"), "ab");
        assert_eq!(strip_micro_markup("<em>a\0b</em>"), "ab");
        assert_eq!(
            escape_html_attr(r#"a&b<c>d"e'f"#),
            "a&amp;b&lt;c&gt;d&quot;e&#39;f"
        );
        assert_eq!(
            sanitize_micro_markup(r#"<sup data-fn="bad id!">[1]</sup>"#),
            "[1]"
        );
    }

    #[test]
    fn sanitize_canonicalizes_i_and_b_tags() {
        let raw = r#"<i class="em">斜体</i>与<b id="strong">粗体</b>"#;
        let clean = sanitize_micro_markup(raw);
        assert_eq!(clean, "<em>斜体</em>与<strong>粗体</strong>");
        assert_eq!(sanitize_micro_markup(&clean), clean);
        assert_eq!(strip_micro_markup(raw), "斜体与粗体");
    }

    #[test]
    fn sanitize_enforces_fn_id_boundary_length_and_charset() {
        let id_64 = "a".repeat(64);
        let id_65 = "a".repeat(65);
        let ok_raw = format!(r#"<sup data-fn="{id_64}" onclick="x">[1]</sup>"#);
        let ok_expected = format!(r#"<sup data-fn="{id_64}">[1]</sup>"#);
        assert_eq!(sanitize_micro_markup(&ok_raw), ok_expected);

        let too_long_raw = format!(r#"<sup data-fn="{id_65}">[2]</sup>"#);
        assert_eq!(sanitize_micro_markup(&too_long_raw), "[2]");

        assert_eq!(sanitize_micro_markup(r#"<sup data-fn="">[3]</sup>"#), "[3]");
        assert_eq!(
            sanitize_micro_markup(r#"<sup data-fn="fn_1-a:b.2">[4]</sup>"#),
            r#"<sup data-fn="fn_1-a:b.2">[4]</sup>"#
        );
        assert_eq!(
            sanitize_micro_markup(r#"<sup data-fn="fn/1">[5]</sup>"#),
            "[5]"
        );
        assert_eq!(
            sanitize_micro_markup(r#"<sup data-fn="注1">[6]</sup>"#),
            "[6]"
        );
        assert_eq!(sanitize_micro_markup("<sup>[7]</sup>"), "[7]");
    }

    #[test]
    fn strip_micro_markup_decodes_html_entities() {
        assert_eq!(
            strip_micro_markup("3 &lt; 5 &amp; 7 &gt; 2 &quot;hi&quot; &#39;ok&#39; &#x2014;"),
            "3 < 5 & 7 > 2 \"hi\" 'ok' —"
        );
        assert_eq!(
            strip_micro_markup("<em>A &amp; B</em><ruby>X&lt;Y<rt>ignored</rt></ruby>"),
            "A & BX<Y"
        );
    }

    #[test]
    fn strip_micro_markup_drops_rt_and_keeps_base_text() {
        let clean = r#"<em>绝对</em>是<ruby>超电磁炮<rp>（</rp><rt>Railgun</rt><rp>）</rp></ruby><sup data-fn="fn1">[1]</sup>！"#;
        assert_eq!(strip_micro_markup(clean), "绝对是超电磁炮[1]！");
    }

    #[test]
    fn ruby_and_orphan_rt_canonicalization_and_strip_consistency() {
        let cases = [
            // Orphan <rt> outside <ruby> dropped
            ("前<rt>孤立</rt>後", "前後", "前後"),
            // Missing or whitespace-only <rt> unwraps to base
            ("<ruby>超電磁砲</ruby>", "超電磁砲", "超電磁砲"),
            ("<ruby>超電磁砲<rt>   </rt></ruby>", "超電磁砲", "超電磁砲"),
            (
                "<ruby><em>超</em>電磁砲<rt></rt></ruby>",
                "<em>超</em>電磁砲",
                "超電磁砲",
            ),
            // Empty base unwraps to escaped <rt> so text is never silently lost
            ("<ruby><rt>レールガン</rt></ruby>", "レールガン", "レールガン"),
            (
                "<ruby>   <rt>A &lt; B</rt></ruby>",
                "A &lt; B",
                "A < B",
            ),
            // Nested tags inside <ruby> and <rt>
            (
                "<ruby><ruby>超電磁砲</ruby><rt><span>レール</span>ガン</rt></ruby>",
                "<ruby>超電磁砲<rt>レールガン</rt></ruby>",
                "超電磁砲",
            ),
            (
                "<ruby><em><ruby>超電磁砲<rt>レールガン</rt></ruby></em></ruby>",
                "<ruby><em>超電磁砲</em><rt>レールガン</rt></ruby>",
                "超電磁砲",
            ),
            (
                "<ruby><em>超<rt>ちょう</rt></em>電磁砲</ruby>",
                "<ruby><em>超</em>電磁砲<rt>ちょう</rt></ruby>",
                "超電磁砲",
            ),
            (
                "<ruby>漢<rt>か<rt>ん</rt></rt></ruby>",
                "<ruby>漢<rt>かん</rt></ruby>",
                "漢",
            ),
            (
                "<ruby><em><rt>レールガン</rt></em></ruby>",
                "レールガン",
                "レールガン",
            ),
            // Both empty
            ("<ruby><em></em><rt>  </rt></ruby>", "", ""),
        ];

        for (raw, expected_sanitized, expected_plain) in cases {
            let sanitized = sanitize_micro_markup(raw);
            assert_eq!(sanitized, expected_sanitized, "sanitize mismatch for {raw}");
            assert_eq!(
                sanitize_micro_markup(&sanitized),
                sanitized,
                "sanitize not idempotent for {raw}"
            );
            let plain_direct = strip_micro_markup(raw);
            let plain_after_sanitize = strip_micro_markup(&sanitized);
            assert_eq!(plain_direct, expected_plain, "strip mismatch for {raw}");
            assert_eq!(
                plain_after_sanitize, plain_direct,
                "strip(sanitize(s)) != strip(s) for {raw}"
            );
        }
    }

    #[test]
    fn deeply_nested_5000_tags_do_not_overflow_stack() {
        // Run on a constrained 2 MiB thread stack (matching Tokio worker defaults)
        let handle = std::thread::Builder::new()
            .name("small-stack-markup".into())
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let deep_span = format!("{}ok{}", "<span>".repeat(5000), "</span>".repeat(5000));
                assert_eq!(sanitize_micro_markup(&deep_span), "ok");
                assert_eq!(strip_micro_markup(&deep_span), "ok");

                let deep_em = format!("{}ok{}", "<em>".repeat(5000), "</em>".repeat(5000));
                let clean_em = sanitize_micro_markup(&deep_em);
                assert_eq!(clean_em, deep_em);
                assert_eq!(strip_micro_markup(&deep_em), "ok");
            })
            .expect("spawn thread");
        handle.join().expect("thread must not overflow stack");
    }
}
