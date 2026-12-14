//! 翻译请求的提示词组装（文案为本项目自拟）。
//!
//! system 放稳定的规则与输出格式；user 放每次请求变化的部分，顺序固定为：
//! 前文参考 → 后文参考 → 术语表 → 原样保留 → 待译条目。system 保持稳定有利于供应商侧的提示词缓存。

use serde::Serialize;

use crate::pipelines::jsonl_window::params::JsonlWindowParams;

/// 「原样保留」一段最多列出多少种标记。
const MAX_MARKUP_SAMPLES: usize = 12;

/// 成对出现、本身不带属性的行内标记。
const SIMPLE_TAGS: [&str; 8] = [
    "<em>",
    "</em>",
    "<strong>",
    "</strong>",
    "<ruby>",
    "<rt>",
    "</rt>",
    "</ruby>",
];

/// 脚注锚点带着各不相同的 id，统一归并成一个样例。
const SUP_SAMPLE: &str = "<sup data-fn=\"…\">…</sup>";

const SYSTEM_RULES: &str = "\
翻译要求：
1. 结合前后文判断谁在对谁说话，理顺主语、谓语和人物关系；人称、代词与敬称按语境转换，不要弄混说话人。
2. 译文要像目标语言的原创小说一样通顺自然：对白符合每个角色的身份和口吻，叙述与说明文字保持原文的语体。
3. 忠实于原文的内容与风格，细节不增不减；原文直白、粗俗或激烈的描写照实译出，不要弱化或改写。
4. 原文不是完整句子（例如只有半句、语气词或省略句）时，译文同样保留不完整的状态，不要替它补全。
5. 原文句末没有句号、逗号等停顿符号时，译文句末也不要添加。
6. 只翻译承载自然语言含义的内容。不表达自然语言含义的符号——变量、占位符、转义序列、标签与样式标记、代码、编号、键名、路径、链接——保持原样；一条内容里两者兼有时，只翻译其中的自然语言部分。
7. 行内标记 <em>、<strong>、<ruby> 与 <rt>、<sup data-fn=\"…\"></sup> 是排版标记：成对的标记继续包住它所对应的译文片段，注音留在对应的词上，脚注锚点留在对应的位置，不要丢弃、改写或新增标记。";

const ANALYSIS_SECTION: &str = "\
动笔之前，先在 <analysis></analysis> 中用两行写出你的判断，再输出译文：
<analysis>
- 语境：影响理解的指代、说话人关系与语气
- 处理：这一批里关键的约束、歧义或难点的处理方式
</analysis>

";

const OUTPUT_FORMAT: &str = "\
输出格式：
每一条输入对应输出一行 JSON（JSON Lines），不要输出代码围栏、序号列表或任何 JSON 之外的内容。id 与输入一致，text 是该条的译文。示例：
{\"id\":0,\"text\":\"<第一条的译文>\"}
{\"id\":1,\"text\":\"<第二条的译文>\"}";

pub const PRECEDING_TITLE: &str = "【前文参考】仅供理解语境，不要翻译：";
pub const FOLLOWING_TITLE: &str = "【后文参考】仅供理解语境，不要翻译：";
pub const GLOSSARY_TITLE: &str =
    "【术语表】格式为「原文 -> 译文 #说明」。原文出现左边的词时，结合说明与语境采用右边的译法：";
pub const MARKUP_TITLE: &str = "【原样保留】下面是排版标记，不属于自然语言，译文中必须原样保留：";
pub const INPUT_TITLE: &str = "【待译条目】逐条翻译，保留条目内部的换行，id 原样照抄：";

/// user 消息的各段输入；空切片对应的段不会出现。
#[derive(Debug, Clone, Copy, Default)]
pub struct UserPromptParts<'a> {
    /// 块首之前的参考原文，按原文顺序。
    pub preceding: &'a [&'a str],
    /// 块尾之后的参考原文，按原文顺序。
    pub following: &'a [&'a str],
    /// 已格式化的术语行（`原文 -> 译文 #说明`）。
    pub glossary_lines: &'a [String],
    /// 本块的待译原文，顺序即请求 id。
    pub request_texts: &'a [&'a str],
}

/// 组装 system 消息：目标 → 翻译要求 →（可选）思考段 → 输出格式，各段之间空一行。
pub fn build_system(params: &JsonlWindowParams, target_language: &str) -> String {
    let mut system = format!(
        "你是一名小说译者。请把给出的{}原文逐条翻译成{}，只输出译文，不要解释。\n\n{}\n\n",
        params.source_language.trim(),
        target_language.trim(),
        SYSTEM_RULES
    );
    if params.prompt_enhancement {
        system.push_str(ANALYSIS_SECTION);
    }
    system.push_str(OUTPUT_FORMAT);
    system
}

/// 组装 user 消息。
pub fn build_user(parts: &UserPromptParts<'_>) -> String {
    let mut sections: Vec<String> = Vec::with_capacity(5);

    if !parts.preceding.is_empty() {
        sections.push(format!(
            "{PRECEDING_TITLE}\n{}",
            join_context_lines(parts.preceding)
        ));
    }
    if !parts.following.is_empty() {
        sections.push(format!(
            "{FOLLOWING_TITLE}\n{}",
            join_context_lines(parts.following)
        ));
    }
    if !parts.glossary_lines.is_empty() {
        sections.push(format!(
            "{GLOSSARY_TITLE}\n{}",
            parts.glossary_lines.join("\n")
        ));
    }
    let samples = extract_markup_samples(parts.request_texts);
    if !samples.is_empty() {
        sections.push(format!("{MARKUP_TITLE}\n{}", samples.join("\n")));
    }
    sections.push(format!(
        "{INPUT_TITLE}\n```jsonline\n{}\n```",
        join_input_lines(parts.request_texts)
    ));

    sections.join("\n\n")
}

/// 参考原文一条占一行，条目内部的换行写成字面量 `\n`。
fn join_context_lines(texts: &[&str]) -> String {
    texts
        .iter()
        .map(|text| {
            text.trim()
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .replace('\n', "\\n")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Serialize)]
struct InputLine<'a> {
    id: usize,
    text: &'a str,
}

fn join_input_lines(texts: &[&str]) -> String {
    texts
        .iter()
        .enumerate()
        .filter_map(|(id, text)| serde_json::to_string(&InputLine { id, text }).ok())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 收集原文里出现的行内标记，作为「原样保留」的示例；按首次出现的顺序去重。
pub fn extract_markup_samples(texts: &[&str]) -> Vec<String> {
    let mut samples: Vec<String> = Vec::new();
    for text in texts {
        let mut rest = *text;
        while samples.len() < MAX_MARKUP_SAMPLES {
            let Some(start) = rest.find('<') else {
                break;
            };
            let Some(offset) = rest[start..].find('>') else {
                break;
            };
            // `<` 与 `>` 都是 ASCII，切出来的 tag 一定落在字符边界上
            let tag = &rest[start..=start + offset];
            rest = &rest[start + offset + 1..];
            if SIMPLE_TAGS.contains(&tag) {
                push_unique(&mut samples, tag.to_owned());
            } else if tag.starts_with("<sup") {
                push_unique(&mut samples, SUP_SAMPLE.to_owned());
            }
        }
    }
    samples
}

fn push_unique(samples: &mut Vec<String>, sample: String) {
    if !samples.contains(&sample) {
        samples.push(sample);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipelines::jsonl_window::decoder::{ANALYSIS_CLOSE, ANALYSIS_OPEN};

    fn s(text: &str) -> String {
        text.to_owned()
    }

    #[test]
    fn system_with_defaults_states_languages_rules_analysis_and_format() {
        let params = JsonlWindowParams {
            source_language: "日文".into(),
            ..JsonlWindowParams::default()
        };
        let system = build_system(&params, "中文");
        assert_eq!(
            system,
            "你是一名小说译者。请把给出的日文原文逐条翻译成中文，只输出译文，不要解释。\n\n\
             翻译要求：\n\
             1. 结合前后文判断谁在对谁说话，理顺主语、谓语和人物关系；人称、代词与敬称按语境转换，不要弄混说话人。\n\
             2. 译文要像目标语言的原创小说一样通顺自然：对白符合每个角色的身份和口吻，叙述与说明文字保持原文的语体。\n\
             3. 忠实于原文的内容与风格，细节不增不减；原文直白、粗俗或激烈的描写照实译出，不要弱化或改写。\n\
             4. 原文不是完整句子（例如只有半句、语气词或省略句）时，译文同样保留不完整的状态，不要替它补全。\n\
             5. 原文句末没有句号、逗号等停顿符号时，译文句末也不要添加。\n\
             6. 只翻译承载自然语言含义的内容。不表达自然语言含义的符号——变量、占位符、转义序列、标签与样式标记、代码、编号、键名、路径、链接——保持原样；一条内容里两者兼有时，只翻译其中的自然语言部分。\n\
             7. 行内标记 <em>、<strong>、<ruby> 与 <rt>、<sup data-fn=\"…\"></sup> 是排版标记：成对的标记继续包住它所对应的译文片段，注音留在对应的词上，脚注锚点留在对应的位置，不要丢弃、改写或新增标记。\n\
             \n\
             动笔之前，先在 <analysis></analysis> 中用两行写出你的判断，再输出译文：\n\
             <analysis>\n\
             - 语境：影响理解的指代、说话人关系与语气\n\
             - 处理：这一批里关键的约束、歧义或难点的处理方式\n\
             </analysis>\n\
             \n\
             输出格式：\n\
             每一条输入对应输出一行 JSON（JSON Lines），不要输出代码围栏、序号列表或任何 JSON 之外的内容。id 与输入一致，text 是该条的译文。示例：\n\
             {\"id\":0,\"text\":\"<第一条的译文>\"}\n\
             {\"id\":1,\"text\":\"<第二条的译文>\"}"
        );
        assert!(system.contains(ANALYSIS_OPEN) && system.contains(ANALYSIS_CLOSE));
    }

    #[test]
    fn system_without_enhancement_omits_the_analysis_section() {
        let params = JsonlWindowParams {
            prompt_enhancement: false,
            source_language: " 英文 ".into(),
            ..JsonlWindowParams::default()
        };
        let system = build_system(&params, " 简体中文 ");
        assert!(system.starts_with("你是一名小说译者。请把给出的英文原文逐条翻译成简体中文"));
        assert!(!system.contains(ANALYSIS_OPEN), "关闭增强后不再要求思考段");
        assert!(system.ends_with(
            "示例：\n{\"id\":0,\"text\":\"<第一条的译文>\"}\n{\"id\":1,\"text\":\"<第二条的译文>\"}"
        ));
    }

    #[test]
    fn user_only_contains_the_input_section_when_optional_parts_are_empty() {
        let texts = ["第一段", "第二段"];
        let user = build_user(&UserPromptParts {
            request_texts: &texts,
            ..UserPromptParts::default()
        });
        assert_eq!(
            user,
            "【待译条目】逐条翻译，保留条目内部的换行，id 原样照抄：\n\
             ```jsonline\n\
             {\"id\":0,\"text\":\"第一段\"}\n\
             {\"id\":1,\"text\":\"第二段\"}\n\
             ```"
        );
    }

    #[test]
    fn user_lays_out_sections_in_fixed_order() {
        let preceding = ["前一段", "前二段\n第二行"];
        let following = ["后一段"];
        let glossary = [s("セラ -> 赛拉 #女性角色，王女"), s("王都 -> 王都")];
        let texts = [
            "<em>强调</em>的句子",
            "带脚注<sup data-fn=\"fn1\">[1]</sup>的句子",
        ];
        let user = build_user(&UserPromptParts {
            preceding: &preceding,
            following: &following,
            glossary_lines: &glossary,
            request_texts: &texts,
        });
        assert_eq!(
            user,
            "【前文参考】仅供理解语境，不要翻译：\n\
             前一段\n\
             前二段\\n第二行\n\
             \n\
             【后文参考】仅供理解语境，不要翻译：\n\
             后一段\n\
             \n\
             【术语表】格式为「原文 -> 译文 #说明」。原文出现左边的词时，结合说明与语境采用右边的译法：\n\
             セラ -> 赛拉 #女性角色，王女\n\
             王都 -> 王都\n\
             \n\
             【原样保留】下面是排版标记，不属于自然语言，译文中必须原样保留：\n\
             <em>\n\
             </em>\n\
             <sup data-fn=\"…\">…</sup>\n\
             \n\
             【待译条目】逐条翻译，保留条目内部的换行，id 原样照抄：\n\
             ```jsonline\n\
             {\"id\":0,\"text\":\"<em>强调</em>的句子\"}\n\
             {\"id\":1,\"text\":\"带脚注<sup data-fn=\\\"fn1\\\">[1]</sup>的句子\"}\n\
             ```"
        );
    }

    #[test]
    fn input_lines_are_compact_json_with_escaped_control_characters() {
        let texts = ["引号\"与反斜杠\\和中文", "换行\n制表\t", ""];
        let lines = join_input_lines(&texts);
        let expected = [
            s(r#"{"id":0,"text":"引号\"与反斜杠\\和中文"}"#),
            s(r#"{"id":1,"text":"换行\n制表\t"}"#),
            s(r#"{"id":2,"text":""}"#),
        ];
        assert_eq!(
            lines.split('\n').collect::<Vec<_>>(),
            expected.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert!(
            !lines.contains("\\u"),
            "非 ASCII 字符保持原样，不转成 \\u 转义"
        );
    }

    #[test]
    fn markup_samples_are_deduplicated_ordered_and_capped() {
        let texts = [
            "甲<em>一</em>乙<ruby>漢<rt>かん</rt></ruby>",
            "丙<em>二</em>丁<sup data-fn=\"fn1\">[1]</sup>",
            "戊<sup data-fn=\"fn2\">[2]</sup> 3 < 5 且 a < b",
        ];
        assert_eq!(
            extract_markup_samples(&texts),
            vec![
                "<em>",
                "</em>",
                "<ruby>",
                "<rt>",
                "</rt>",
                "</ruby>",
                "<sup data-fn=\"…\">…</sup>",
            ],
            "按首次出现的顺序去重；脚注锚点归并为一个样例；比较符号不算标记"
        );
        assert!(extract_markup_samples(&["没有任何标记的句子"]).is_empty());
        assert!(
            extract_markup_samples(&["未知 <span class=\"x\">标签</span> 不算"]).is_empty(),
            "白名单之外的标签清洗时会被剥掉，不必让模型保留"
        );

        let many: Vec<String> = (0..40).map(|n| format!("<em>{n}</em>")).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(extract_markup_samples(&refs).len(), 2, "同一种标记只列一次");

        let kinds: Vec<String> = SIMPLE_TAGS.iter().map(|tag| format!("{tag}x")).collect();
        let refs: Vec<&str> = kinds.iter().map(String::as_str).collect();
        assert_eq!(
            extract_markup_samples(&refs).len(),
            SIMPLE_TAGS.len(),
            "白名单里的标记各自都能被识别"
        );
    }
}
