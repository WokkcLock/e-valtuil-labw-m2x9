//! 模型回复的解码：先剥离开头的结构化思考块，再逐行解析 JSON Lines，最后按 id 对齐到请求。
//!
//! 协议：每条请求对应一行 `{"id":<序号>,"text":"<译文>"}`。解码只做「读得出就读」的容错，
//! 译文是否可用（重复 id、空白、只剩标记）在 [`align_decoded`] 里统一判定。

use crate::contract::has_visible_text;

/// 结构化思考块的首尾标签，匹配时不区分大小写。
pub const ANALYSIS_OPEN: &str = "<analysis>";
pub const ANALYSIS_CLOSE: &str = "</analysis>";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedItem {
    pub id: u64,
    pub text: String,
}

/// 剥离回复开头的思考块，返回 `(思考内容, 正文)`。
///
/// 只处理开头的块，正文内部出现的同名标签属于译文。开头的块没有闭合时正文视为空——
/// 残缺的输出不能当作译文提交。
pub fn strip_leading_analysis(response: &str) -> (String, String) {
    let mut rest = response.trim_start();
    let mut parts: Vec<&str> = Vec::new();
    while starts_with_ci(rest, ANALYSIS_OPEN) {
        let after_open = &rest[ANALYSIS_OPEN.len()..];
        match find_ci(after_open, ANALYSIS_CLOSE) {
            Some(pos) => {
                parts.push(after_open[..pos].trim());
                rest = after_open[pos + ANALYSIS_CLOSE.len()..].trim_start();
            }
            None => {
                parts.push(after_open.trim());
                rest = "";
                break;
            }
        }
    }
    let analysis = parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (analysis, rest.trim().to_owned())
}

/// ASCII 标签的大小写不敏感匹配。UTF-8 自同步，ASCII 字节序列命中处一定是字符边界。
fn starts_with_ci(text: &str, tag: &str) -> bool {
    text.as_bytes()
        .get(..tag.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(tag.as_bytes()))
}

fn find_ci(text: &str, tag: &str) -> Option<usize> {
    let (hay, needle) = (text.as_bytes(), tag.as_bytes());
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len())
        .find(|&index| hay[index..index + needle.len()].eq_ignore_ascii_case(needle))
}

/// 逐行解析 JSON Lines；一行都没解析出来时退回整段（单个对象或对象数组）。
pub fn decode_jsonl(body: &str) -> Vec<DecodedItem> {
    let normalized = normalize_newlines(body);
    let mut items = Vec::new();
    for line in normalized.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("```") {
            continue;
        }
        if let Some(item) = parse_item(trimmed) {
            items.push(item);
        }
    }
    if !items.is_empty() {
        return items;
    }

    let whole = normalized.trim();
    if whole.is_empty() {
        return Vec::new();
    }
    if let Ok(serde_json::Value::Array(values)) = serde_json::from_str::<serde_json::Value>(whole) {
        return values.iter().filter_map(item_from_value).collect();
    }
    parse_item(whole).into_iter().collect()
}

/// 把 `\r\n` / `\r` 统一成 `\n`；不含回车时只做一次复制。
pub(super) fn normalize_newlines(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_owned()
    }
}

/// 解析一行：严格 JSON → 去掉多余逗号再试 → 直接定位 `id` / `text` 两个字段。
fn parse_item(line: &str) -> Option<DecodedItem> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(line)
        && let Some(item) = item_from_value(&value)
    {
        return Some(item);
    }
    let repaired = strip_trailing_commas(line);
    if repaired != line
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(&repaired)
        && let Some(item) = item_from_value(&value)
    {
        return Some(item);
    }
    extract_fields(line)
}

fn item_from_value(value: &serde_json::Value) -> Option<DecodedItem> {
    let object = value.as_object()?;
    let id = match object.get("id")? {
        serde_json::Value::Number(number) => number.as_u64()?,
        serde_json::Value::String(text) => text.trim().parse::<u64>().ok()?,
        _ => return None,
    };
    let text = object.get("text")?.as_str()?.to_owned();
    Some(DecodedItem { id, text })
}

/// 去掉 `}` / `]` 前多余的逗号，字符串内部不动。
fn strip_trailing_commas(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            out.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
            out.push(byte);
            index += 1;
            continue;
        }
        if byte == b',' {
            let mut look = index + 1;
            while matches!(bytes.get(look), Some(b' ') | Some(b'\t')) {
                look += 1;
            }
            if matches!(bytes.get(look), Some(b'}') | Some(b']')) {
                index += 1;
                continue;
            }
        }
        out.push(byte);
        index += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| line.to_owned())
}

fn extract_fields(line: &str) -> Option<DecodedItem> {
    let id = extract_id(line)?;
    let text = extract_text(line)?;
    Some(DecodedItem { id, text })
}

/// 定位 `"key":` 之后值的起始下标。字符串内部的同名片段后面不会紧跟冒号，自然被排除。
fn find_value_start(line: &str, key: &str) -> Option<usize> {
    let quoted = format!("\"{key}\"");
    let bytes = line.as_bytes();
    let mut from = 0;
    while let Some(rel) = line.get(from..)?.find(&quoted) {
        let mut cursor = from + rel + quoted.len();
        while matches!(bytes.get(cursor), Some(b' ') | Some(b'\t')) {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b':') {
            from += rel + quoted.len();
            continue;
        }
        cursor += 1;
        while matches!(bytes.get(cursor), Some(b' ') | Some(b'\t')) {
            cursor += 1;
        }
        return Some(cursor);
    }
    None
}

/// 读出 `"id"` 的值：数字，或带引号的纯数字。
fn extract_id(line: &str) -> Option<u64> {
    let rest = &line[find_value_start(line, "id")?..];
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

/// 读出 `"text"` 的 JSON 字符串（到未转义的引号为止）并反转义。
fn extract_text(line: &str) -> Option<String> {
    let rest = &line[find_value_start(line, "text")?..];
    let body = rest.strip_prefix('"')?;
    let bytes = body.as_bytes();
    let mut cursor = 0;
    let mut escaped = false;
    let end = loop {
        match bytes.get(cursor) {
            // 没有闭合引号：这一行读不出完整译文
            None => return None,
            Some(b'"') if !escaped => break cursor,
            Some(b'\\') => escaped = !escaped,
            Some(_) => escaped = false,
        }
        cursor += 1;
    };
    let literal = format!("\"{}\"", &body[..end]);
    serde_json::from_str::<String>(&literal).ok().or_else(|| {
        // 非法转义导致反转义失败时保留原始片段，只还原最常见的两种转义
        Some(body[..end].replace("\\\"", "\"").replace("\\\\", "\\"))
    })
}

/// 把解码结果对齐到请求：下标即请求 id。
///
/// 未知 id 忽略；同一 id 出现多次时全部丢弃；空白或去掉行内标记后没有可见文字的译文视为无效。
pub fn align_decoded(decoded: Vec<DecodedItem>, request_count: usize) -> Vec<Option<String>> {
    let mut slots: Vec<Option<String>> = vec![None; request_count];
    let mut duplicated = vec![false; request_count];
    for item in decoded {
        let Some(slot) = usize::try_from(item.id)
            .ok()
            .filter(|&slot| slot < request_count)
        else {
            continue;
        };
        if slots[slot].is_some() {
            duplicated[slot] = true;
        }
        slots[slot] = Some(item.text);
    }
    for (slot, text) in slots.iter_mut().enumerate() {
        *text = if duplicated[slot] {
            None
        } else {
            text.take()
                .map(|text| text.trim().to_owned())
                .filter(|text| has_visible_text(text))
        };
    }
    slots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_removes_leading_analysis_blocks_case_insensitively() {
        let (analysis, body) = strip_leading_analysis(
            "  <analysis>\n- 语境：姐妹对话\n- 处理：敬称译出\n</analysis>\n{\"id\":0,\"text\":\"译文\"}",
        );
        assert_eq!(analysis, "- 语境：姐妹对话\n- 处理：敬称译出");
        assert_eq!(body, "{\"id\":0,\"text\":\"译文\"}");

        let (analysis, body) = strip_leading_analysis(
            "<ANALYSIS>第一段</ANALYSIS>\n\n<Analysis>第二段</Analysis>\n正文",
        );
        assert_eq!(analysis, "第一段\n第二段");
        assert_eq!(body, "正文");
    }

    #[test]
    fn strip_keeps_tags_inside_body_and_plain_responses() {
        let (_, body) = strip_leading_analysis("前文 <analysis>这不是思考块</analysis> 后文");
        assert_eq!(body, "前文 <analysis>这不是思考块</analysis> 后文");

        let (analysis, body) = strip_leading_analysis("  {\"id\":0,\"text\":\"译文\"}  ");
        assert_eq!(analysis, "");
        assert_eq!(body, "{\"id\":0,\"text\":\"译文\"}");
    }

    #[test]
    fn unclosed_leading_block_voids_the_response() {
        let (analysis, body) =
            strip_leading_analysis("<analysis>\n写到一半断了\n{\"id\":0,\"text\":\"残缺\"}");
        assert_eq!(body, "", "未闭合的思考块之后不能当作译文");
        assert!(analysis.contains("写到一半断了"));
    }

    #[test]
    fn decode_reads_fenced_jsonl_and_skips_noise() {
        let body = "```\n```jsonline\n{\"id\":0,\"text\":\"第一段\"}\n\n{\"id\":1,\"text\":\"第二段\"}\n```";
        assert_eq!(
            decode_jsonl(body),
            vec![
                DecodedItem {
                    id: 0,
                    text: "第一段".into()
                },
                DecodedItem {
                    id: 1,
                    text: "第二段".into()
                },
            ]
        );
    }

    #[test]
    fn decode_normalizes_crlf_and_accepts_string_ids_and_trailing_commas() {
        let body = "{\"id\":\"0\",\"text\":\"甲\",}\r\n{\"id\": \"2\", \"text\": \"丙\",}\r\n{不是 JSON}\r\n";
        assert_eq!(
            decode_jsonl(body),
            vec![
                DecodedItem {
                    id: 0,
                    text: "甲".into()
                },
                DecodedItem {
                    id: 2,
                    text: "丙".into()
                },
            ]
        );
    }

    #[test]
    fn decode_falls_back_to_field_extraction_when_json_is_broken() {
        // text 里的换行没有转义：按行读不出闭合引号，整段兜底直接定位字段并把原文换行读回来
        let body = "{\"id\":1,\"text\":\"上句\n下句\"}";
        assert_eq!(
            decode_jsonl(body),
            vec![DecodedItem {
                id: 1,
                text: "上句\n下句".into()
            }]
        );

        let body = "结果如下：{\"id\": 3, \"text\": \"带 \\\"引号\\\" 的译文\"}";
        assert_eq!(
            decode_jsonl(body),
            vec![DecodedItem {
                id: 3,
                text: "带 \"引号\" 的译文".into()
            }]
        );

        // 完全没有闭合引号：读不出译文
        assert!(decode_jsonl("{\"id\":4,\"text\":\"断了").is_empty());
    }

    #[test]
    fn decode_falls_back_to_whole_object_or_array() {
        assert_eq!(
            decode_jsonl("{\"id\":0,\"text\":\"整段\"}"),
            vec![DecodedItem {
                id: 0,
                text: "整段".into()
            }]
        );
        assert_eq!(
            decode_jsonl("[\n  {\"id\":0,\"text\":\"甲\"},\n  {\"id\":1,\"text\":\"乙\"}\n]"),
            vec![
                DecodedItem {
                    id: 0,
                    text: "甲".into()
                },
                DecodedItem {
                    id: 1,
                    text: "乙".into()
                },
            ]
        );
        assert!(decode_jsonl("").is_empty());
        assert!(decode_jsonl("```\n```").is_empty());
        assert!(decode_jsonl("抱歉，我无法完成这个请求。").is_empty());
    }

    #[test]
    fn decode_unescapes_json_strings() {
        let body = r#"{"id":0,"text":"第一行\n第二行 \"引号\" 反斜杠 \\ 结束"}"#;
        assert_eq!(
            decode_jsonl(body),
            vec![DecodedItem {
                id: 0,
                text: "第一行\n第二行 \"引号\" 反斜杠 \\ 结束".into()
            }]
        );
    }

    #[test]
    fn strip_trailing_commas_leaves_strings_alone() {
        assert_eq!(
            strip_trailing_commas(r#"{"id":0,"text":"逗号, } 在字符串里", "note":"x",}"#),
            r#"{"id":0,"text":"逗号, } 在字符串里", "note":"x"}"#
        );
    }

    #[test]
    fn align_drops_unknown_duplicate_blank_and_markup_only_items() {
        let decoded = vec![
            DecodedItem {
                id: 0,
                text: " 译文零 ".into(),
            },
            DecodedItem {
                id: 1,
                text: "第一个".into(),
            },
            DecodedItem {
                id: 1,
                text: "第二个".into(),
            },
            DecodedItem {
                id: 2,
                text: "   ".into(),
            },
            DecodedItem {
                id: 3,
                text: "<em></em>".into(),
            },
            DecodedItem {
                id: 4,
                text: "<em>有字</em>".into(),
            },
            DecodedItem {
                id: 99,
                text: "越界".into(),
            },
            DecodedItem {
                id: u64::MAX,
                text: "溢出".into(),
            },
        ];
        assert_eq!(
            align_decoded(decoded, 5),
            vec![
                Some("译文零".into()),
                None,
                None,
                None,
                Some("<em>有字</em>".into()),
            ]
        );
        assert!(align_decoded(Vec::new(), 0).is_empty());
    }
}
