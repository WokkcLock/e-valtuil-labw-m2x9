//! 术语提取各轮次的提示词与输出结构（文案为本项目自拟）。
//!
//! 三类 user 消息对应提取循环的三个阶段：入口轮采样、种子轮取证、最后的关系裁决。
//! system 保持稳定；解析端对缺字段宽容，但给模型的 schema 仍然要求字段齐全。

use std::sync::LazyLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::evidence::{Corpus, LiteralEvidence, Relation, RelationKind};
use super::{GlossaryEntry, Seed, format_entry};
use crate::pipelines::jsonl_window::params::JsonlWindowParams;

/// 模型每轮返回的结构：术语增删 + 新种子。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ExtractionResponse {
    /// 本轮确认的术语增删
    pub terms: Vec<TermOp>,
    /// 下一轮要调查的种子
    pub seeds: Vec<SeedOp>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct TermOp {
    /// `upsert`（新增，或按 src 覆盖已有条目）或 `delete`（按 src 删除）
    #[schemars(required)]
    pub op: String,
    /// 原文里逐字出现的连续片段
    #[schemars(required)]
    pub src: String,
    /// 固定译文；`delete` 时可留空
    #[schemars(required)]
    pub dst: String,
    /// 影响译法或身份的必要说明，没有则留空
    #[schemars(required)]
    pub info: String,
    /// src 为拉丁字母、大小写能区分人名与普通词时为 true
    #[schemars(required)]
    pub case_sensitive: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SeedOp {
    /// 一句话说明要查什么、为什么值得查
    #[schemars(required)]
    pub pattern: String,
    /// 用来在全书里检索的具体词，必须是原文里逐字出现的片段
    #[schemars(required)]
    pub literals: Vec<String>,
}

/// 输出结构对应的严格 JSON Schema（首次使用时生成一次）。
///
/// `#[serde(default)]` 只服务于解析端的宽容；schemars 会把带默认值的字段当成可选，
/// 而严格的结构化输出要求全部字段必填、不允许未知字段，所以生成后再统一收紧。
pub fn response_schema() -> &'static serde_json::Value {
    static SCHEMA: LazyLock<serde_json::Value> = LazyLock::new(|| {
        let mut schema = serde_json::to_value(schemars::schema_for!(ExtractionResponse))
            .unwrap_or_else(|_| serde_json::json!({ "type": "object" }));
        make_strict(&mut schema);
        schema
    });
    &SCHEMA
}

/// 把对象节点收紧成严格形态：全部属性必填、不允许未知字段、去掉逐属性的默认值。
fn make_strict(schema: &mut serde_json::Value) {
    match schema {
        serde_json::Value::Object(map) => {
            let is_object = map.get("type").and_then(serde_json::Value::as_str) == Some("object");
            if is_object {
                if let Some(names) = map
                    .get("properties")
                    .and_then(serde_json::Value::as_object)
                    .map(|properties| properties.keys().cloned().collect::<Vec<_>>())
                    && !names.is_empty()
                {
                    map.insert("required".into(), serde_json::json!(names));
                }
                map.insert(
                    "additionalProperties".into(),
                    serde_json::Value::Bool(false),
                );
            }
            for (key, value) in map.iter_mut() {
                if key == "properties" {
                    for property in value
                        .as_object_mut()
                        .into_iter()
                        .flatten()
                        .map(|(_, property)| property)
                    {
                        if let Some(property) = property.as_object_mut() {
                            property.remove("default");
                        }
                        make_strict(property);
                    }
                } else {
                    make_strict(value);
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(make_strict),
        serde_json::Value::Null => {}
        _ => {}
    }
}

/// 一段采样原文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampledRegion {
    /// 起始条目所在章节的序号（从 1 起，仅用于提示词展示）。
    pub chapter_no: usize,
    pub text: String,
}

const COLLECTION_RULES: &str = "\
收录范围：人名、别名、姓氏、家族、地名、组织，以及作品特有的物品、技能、生物、概念。身份能合理确认、并且全书需要保持一致译法时就应该收录。
不收录：普通的职业、称谓、描述性表达——除非它们承担必要的身份区分或有特殊译法。出现次数多、字面相似，都不能单独作为收录理由。
判断依据的优先级：原文中的明确说明 > 上下文 > 已确认的同类对象 > 一般语言知识；原文里的反例优先于一般经验。";

const FIELD_RULES: &str = "\
每条术语的字段：
- src：原文里逐字出现的连续片段。取最短而且边界自然的写法；程序按字面匹配，所以必须在原文里原样找得到。
- dst：固定的译文，不能为空，并且与身份和适用条件一致。
- info：影响译法、身份或消歧的必要说明，例如「女性角色，王国的第二王女」「只在指代组织时采用这个译法」。角色请写明性别。没有就留空。
- case_sensitive：src 是拉丁字母，且大小写能区分人名与普通词时填 true，否则填 false。

同一个名字可能指不同的人或事物，要靠语境区分：能在一句之内分辨的，把条件写进 info；分辨不了的，按身份拆成更具体的 src。";

const SEED_RULES: &str = "\
另外，请从这次的阅读里提炼接下来值得调查的线索（种子）。一条种子包含：
- pattern：一句话说明要查什么、为什么值得查。可以从这些方向想：新出现的名字或称谓、与已确认对象同类的其他对象、同一个名字的不同译法、人物之间的家族或所属关系、名字恰好嵌在普通词里的边界情况。
- literals：用来在全书检索的具体词，1 到 3 个，必须是原文里逐字出现的片段。

没有值得再查的线索时 seeds 留空数组。";

const OUTPUT_RULES: &str = "\
输出格式：只输出一个 JSON 对象，不要代码围栏，也不要解释。
{\"terms\":[{\"op\":\"upsert\",\"src\":\"原文片段\",\"dst\":\"固定译文\",\"info\":\"说明，可留空\",\"case_sensitive\":false}],\"seeds\":[{\"pattern\":\"一句话的调查线索\",\"literals\":[\"检索词\"]}]}";

/// 入口轮与种子轮共用的 system 消息。
pub fn extraction_system(params: &JsonlWindowParams, target_language: &str) -> String {
    format!(
        "你是小说的术语整理助手。任务是为一部{source}小说整理需要全书统一的专名译法，目标语言是{target}。\n\n\
         {COLLECTION_RULES}\n\n\
         {FIELD_RULES}\n\n\
         {SEED_RULES}\n\n\
         {OUTPUT_RULES}",
        source = params.source_language.trim(),
        target = target_language.trim(),
    )
}

/// 关系裁决轮的 system 消息：不再产出种子，只做合并、拆分与条件说明。
pub fn relation_system(params: &JsonlWindowParams, target_language: &str) -> String {
    format!(
        "你是小说的术语整理助手。下面是一部{source}小说已有的术语表（目标语言是{target}），\
         以及程序按字面相似找出的条目关系线索。请据此核对并修正术语表。\n\n\
         {COLLECTION_RULES}\n\n\
         {FIELD_RULES}\n\n\
         处理原则：\n\
         - 字面关系只是线索，是否指向同一个实体要靠意思和语境判断。\n\
         - 确实是同一实体的重复条目要合并，保留最合适的 src 与译法。\n\
         - 字面相近但身份不同的（例如角色名与同名的教团），必须分开保留。\n\
         - 同一个名字需要靠语境区分的，把适用条件写进 info。\n\
         - 没有问题的条目不必改动；需要改动的条目用 upsert 给出完整内容，要删除的用 delete。\n\
         - seeds 留空数组。\n\n\
         {OUTPUT_RULES}",
        source = params.source_language.trim(),
        target = target_language.trim(),
    )
}

/// 不支持严格 JSON 输出的模型使用的降级 system：原指令 + schema。
pub fn fallback_system(system: &str) -> String {
    format!(
        "{system}\n\n请严格按照下面的 JSON Schema 输出：\n{}",
        response_schema()
    )
}

/// 入口轮的 user 消息：若干互不相连的采样片段。
pub fn entry_user(regions: &[SampledRegion]) -> String {
    let mut user = String::from("【采样原文】以下片段取自全书的不同位置：\n");
    for (index, region) in regions.iter().enumerate() {
        user.push_str(&format!(
            "\n── 片段 {}（第 {} 章附近）──\n{}\n",
            index + 1,
            region.chapter_no,
            region.text.trim()
        ));
    }
    user.push_str(
        "\n请找出这些片段里应该收录的术语并给出固定译法，再提炼下一批要在全书范围内调查的种子。",
    );
    user
}

/// 种子轮的 user 消息：已有术语、本轮种子与每个种子的字面命中证据。
pub fn seed_round_user(
    entries: &[GlossaryEntry],
    seeds: &[Seed],
    evidences: &[LiteralEvidence],
    corpus: &Corpus<'_>,
) -> String {
    let mut user = String::from("【已有术语】可以新增、覆盖或删除：\n");
    if entries.is_empty() {
        user.push_str("（暂无）\n");
    }
    for entry in entries {
        user.push_str(&format_entry(entry));
        user.push('\n');
    }

    user.push_str("\n【本轮调查的种子】\n");
    for (index, (seed, evidence)) in seeds.iter().zip(evidences).enumerate() {
        user.push_str(&format!(
            "{}. {}（检索词：{}）\n",
            index + 1,
            seed.pattern.trim(),
            seed.literals.join("、")
        ));
        user.push_str(&render_evidence(evidence, corpus));
    }

    user.push_str(
        "\n请依据证据处理这些种子：确认或修正相关术语（op 用 upsert）；判定不该收录的用 delete（只需 src）。\
         译法必须有原文证据支撑，不要凭印象。最后提炼新的种子；没有就留空数组。",
    );
    user
}

fn render_evidence(evidence: &LiteralEvidence, corpus: &Corpus<'_>) -> String {
    if evidence.patterns.is_empty() {
        return String::from("   （这个种子没有给出检索词，请根据描述判断如何处理）\n");
    }
    let mut out = String::new();
    for pattern in &evidence.patterns {
        if pattern.matched_item_count == 0 {
            out.push_str(&format!("   - 「{}」：全书没有命中\n", pattern.key));
            continue;
        }
        out.push_str(&format!(
            "   - 「{}」：命中 {} 条、共 {} 次{}\n",
            pattern.key,
            pattern.matched_item_count,
            pattern.occurrence_count,
            if pattern.samples_complete {
                ""
            } else {
                "（下面只列出部分语境）"
            }
        ));
        for item in &pattern.samples {
            let Some(text) = corpus.text(*item) else {
                continue;
            };
            let before = neighbor_text(corpus, *item, -1);
            let after = neighbor_text(corpus, *item, 1);
            out.push_str(&format!(
                "     · 第 {} 章｜{}{}{}\n",
                item.chapter_index + 1,
                before,
                truncate_middle(text),
                after
            ));
        }
    }
    out
}

fn neighbor_text(corpus: &Corpus<'_>, item: super::evidence::ItemRef, offset: isize) -> String {
    let neighbor_index = isize::try_from(item.item_index)
        .ok()
        .and_then(|index| usize::try_from(index + offset).ok());
    neighbor_index
        .and_then(|index| {
            corpus.text(super::evidence::ItemRef {
                chapter_index: item.chapter_index,
                item_index: index,
            })
        })
        .map(|text| format!("（邻句：{}）", truncate_middle(text)))
        .unwrap_or_default()
}

fn truncate_middle(text: &str) -> String {
    const LIMIT: usize = 200;
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= LIMIT {
        return text.to_owned();
    }
    let head: String = chars[..LIMIT / 2].iter().collect();
    let tail: String = chars[chars.len() - LIMIT / 2..].iter().collect();
    format!("{head}……{tail}")
}

/// 关系裁决轮的 user 消息。
pub fn relation_user(entries: &[GlossaryEntry], relations: &[Relation]) -> String {
    let mut user = String::from("【术语表】\n");
    for entry in entries {
        user.push_str(&format_entry(entry));
        user.push('\n');
    }
    user.push_str("\n【字面关系线索】由程序按原文相似度找出，仅供核对：\n");
    if relations.is_empty() {
        user.push_str("（没有发现字面关系）\n");
    }
    for relation in relations {
        let label = |index: usize| {
            entries
                .get(index)
                .map(|entry| entry.src.trim().to_owned())
                .unwrap_or_else(|| "?".to_owned())
        };
        let parts: Vec<String> = relation
            .entry_indexes
            .iter()
            .map(|&index| label(index))
            .collect();
        match relation.kind {
            RelationKind::Equivalent => {
                user.push_str(&format!("- 写法相同：{}\n", parts.join(" ／ ")));
            }
            RelationKind::Contains => {
                let (container, contained) = (
                    parts.first().cloned().unwrap_or_default(),
                    parts.get(1).cloned().unwrap_or_default(),
                );
                user.push_str(&format!("- 「{container}」包含「{contained}」\n"));
            }
            RelationKind::SharedRoot => {
                user.push_str(&format!(
                    "- 公共片段「{}」：{}\n",
                    relation.root.as_deref().unwrap_or_default(),
                    parts.join(" ／ ")
                ));
            }
        }
    }
    user.push_str("\n请核对术语表并输出需要增删改的条目。");
    user
}

/// 解析模型回复；容忍代码围栏和前后多余的文字。
pub fn parse_response(text: &str) -> Option<ExtractionResponse> {
    let trimmed = text.trim();
    if let Ok(parsed) = serde_json::from_str::<ExtractionResponse>(trimmed) {
        return Some(parsed);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<ExtractionResponse>(&trimmed[start..=end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipelines::jsonl_window::glossary::evidence::{LiteralPattern, match_literals};

    fn params() -> JsonlWindowParams {
        JsonlWindowParams::default()
    }

    #[test]
    fn schema_is_strict_and_lists_every_field_as_required() {
        let schema = response_schema();
        let object_nodes: Vec<&serde_json::Value> = std::iter::once(schema)
            .chain(
                schema["$defs"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(_, value)| value),
            )
            .collect();
        assert_eq!(
            object_nodes.len(),
            3,
            "根对象加上 $defs 里的 TermOp / SeedOp"
        );
        for node in &object_nodes {
            assert_eq!(node["type"], "object");
            assert_eq!(
                node["additionalProperties"],
                serde_json::json!(false),
                "严格模式不允许未知字段：{node}"
            );
            let required = node["required"].as_array().expect("required 是数组");
            for name in required {
                assert!(
                    matches!(name, serde_json::Value::String(_)),
                    "required 里只有属性名：{name}"
                );
            }
            let mut required: Vec<&str> = required
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect();
            required.sort_unstable();
            let mut properties: Vec<&str> = node["properties"]
                .as_object()
                .expect("对象节点有 properties")
                .keys()
                .map(String::as_str)
                .collect();
            properties.sort_unstable();
            assert_eq!(
                required, properties,
                "每个属性都必须出现在 required 里：{node}"
            );
        }
        for property in ["terms", "seeds"] {
            assert!(
                schema["properties"][property].get("default").is_none(),
                "属性节点不带默认值"
            );
        }
        assert_eq!(
            schema["properties"]["terms"]["items"]["$ref"],
            "#/$defs/TermOp"
        );
        assert_eq!(
            schema["properties"]["seeds"]["items"]["$ref"],
            "#/$defs/SeedOp"
        );
        assert_eq!(
            schema["title"], "ExtractionResponse",
            "response_format 的名字取自 title"
        );
    }

    #[test]
    fn parse_accepts_plain_fenced_and_surrounded_json_and_fills_missing_fields() {
        let plain = r#"{"terms":[{"op":"upsert","src":"セラ","dst":"赛拉","info":"","case_sensitive":false}],"seeds":[]}"#;
        assert_eq!(
            parse_response(plain),
            serde_json::from_str::<ExtractionResponse>(plain).ok()
        );

        let fenced = format!("```json\n{plain}\n```");
        assert!(parse_response(&fenced).is_some());

        let surrounded = format!("好的，结果如下：\n{plain}\n以上。");
        assert!(parse_response(&surrounded).is_some());

        let partial: ExtractionResponse =
            parse_response(r#"{"terms":[{"src":"王都","dst":"王都"}]}"#).expect("缺字段也能读");
        assert_eq!(
            partial.terms,
            vec![TermOp {
                src: "王都".into(),
                dst: "王都".into(),
                ..TermOp::default()
            }]
        );
        assert!(partial.seeds.is_empty());

        assert!(parse_response("不是 JSON").is_none());
        assert!(parse_response("}{").is_none());
        assert!(parse_response("").is_none());
    }

    #[test]
    fn system_prompts_state_languages_and_rules() {
        let system = extraction_system(&params(), "中文");
        assert!(system.starts_with("你是小说的术语整理助手。任务是为一部日文小说整理需要全书统一的专名译法，目标语言是中文。"));
        for fragment in [
            "收录范围：",
            "每条术语的字段：",
            "literals",
            "只输出一个 JSON 对象",
        ] {
            assert!(system.contains(fragment), "system 缺少「{fragment}」");
        }

        let relation = relation_system(&params(), "中文");
        assert!(relation.contains("字面关系只是线索"));
        assert!(relation.contains("seeds 留空数组"));
        assert!(
            !relation.contains("提炼接下来值得调查的线索"),
            "裁决轮不再要种子"
        );
    }

    #[test]
    fn fallback_system_appends_the_schema() {
        let fallback = fallback_system("指令");
        assert!(fallback.starts_with("指令\n\n请严格按照下面的 JSON Schema 输出：\n"));
        assert!(fallback.contains("\"terms\""));
    }

    #[test]
    fn entry_user_lists_regions_with_chapter_hints() {
        let user = entry_user(&[
            SampledRegion {
                chapter_no: 3,
                text: "  第一段。\n第二段。  ".into(),
            },
            SampledRegion {
                chapter_no: 40,
                text: "另一段。".into(),
            },
        ]);
        assert_eq!(
            user,
            "【采样原文】以下片段取自全书的不同位置：\n\
             \n── 片段 1（第 3 章附近）──\n第一段。\n第二段。\n\
             \n── 片段 2（第 40 章附近）──\n另一段。\n\
             \n请找出这些片段里应该收录的术语并给出固定译法，再提炼下一批要在全书范围内调查的种子。"
        );
    }

    fn corpus() -> Corpus<'static> {
        Corpus::from_texts(vec![
            vec!["前の文。", "ノア・ヴァレンは長男である。", "次の文。"],
            vec!["「ヴァレン家の者だ」"],
        ])
    }

    #[test]
    fn seed_round_user_shows_terms_seeds_and_evidence_with_context() {
        let corpus = corpus();
        let entries = vec![GlossaryEntry::new("セラ", "赛拉", "女性角色")];
        let seeds = vec![
            Seed::new("核验ヴァレン家族的归属", vec!["ヴァレン".into()]),
            Seed::new("查一个不存在的词", vec!["存在しない".into()]),
            Seed::new("没有检索词的种子", vec![]),
        ];
        let evidences: Vec<LiteralEvidence> = seeds
            .iter()
            .map(|seed| {
                let patterns: Vec<LiteralPattern> = seed
                    .literals
                    .iter()
                    .map(|text| LiteralPattern {
                        key: text.clone(),
                        text: text.clone(),
                        case_sensitive: false,
                    })
                    .collect();
                match_literals(&corpus, &patterns, 3)
            })
            .collect();

        let user = seed_round_user(&entries, &seeds, &evidences, &corpus);
        assert!(user.starts_with("【已有术语】可以新增、覆盖或删除：\nセラ -> 赛拉 #女性角色\n"));
        assert!(
            user.contains("\n【本轮调查的种子】\n1. 核验ヴァレン家族的归属（检索词：ヴァレン）\n")
        );
        assert!(
            user.contains("   - 「ヴァレン」：命中 2 条、共 2 次\n"),
            "统计行：\n{user}"
        );
        assert!(
            user.contains(
                "     · 第 1 章｜（邻句：前の文。）ノア・ヴァレンは長男である。（邻句：次の文。）\n"
            ),
            "命中条目连同前后邻句：\n{user}"
        );
        assert!(
            user.contains("     · 第 2 章｜「ヴァレン家の者だ」\n"),
            "没有邻句时不带括号"
        );
        assert!(user.contains("   - 「存在しない」：全书没有命中\n"));
        assert!(user.contains("3. 没有检索词的种子（检索词：）\n   （这个种子没有给出检索词"));
        assert!(
            user.ends_with(
                "译法必须有原文证据支撑，不要凭印象。最后提炼新的种子；没有就留空数组。"
            )
        );
    }

    #[test]
    fn relation_user_renders_each_relation_kind() {
        let entries = vec![
            GlossaryEntry::new("セラ", "赛拉", ""),
            GlossaryEntry::new("セラ王女", "赛拉公主", ""),
            GlossaryEntry::new("Ｍａｙ", "梅", ""),
            GlossaryEntry::new("may", "梅", ""),
        ];
        let relations = vec![
            Relation {
                kind: RelationKind::Equivalent,
                entry_indexes: vec![2, 3],
                root: None,
            },
            Relation {
                kind: RelationKind::Contains,
                entry_indexes: vec![1, 0],
                root: None,
            },
            Relation {
                kind: RelationKind::SharedRoot,
                entry_indexes: vec![0, 1],
                root: Some("セラ".into()),
            },
        ];
        let user = relation_user(&entries, &relations);
        assert_eq!(
            user,
            "【术语表】\n\
             セラ -> 赛拉\n\
             セラ王女 -> 赛拉公主\n\
             Ｍａｙ -> 梅\n\
             may -> 梅\n\
             \n\
             【字面关系线索】由程序按原文相似度找出，仅供核对：\n\
             - 写法相同：Ｍａｙ ／ may\n\
             - 「セラ王女」包含「セラ」\n\
             - 公共片段「セラ」：セラ ／ セラ王女\n\
             \n\
             请核对术语表并输出需要增删改的条目。"
        );

        let empty = relation_user(&[], &[]);
        assert!(empty.contains("【术语表】\n\n【字面关系线索】"));
        assert!(empty.contains("（没有发现字面关系）"));
    }

    #[test]
    fn long_contexts_are_truncated_in_the_middle() {
        let long = "あ".repeat(500);
        let cut = truncate_middle(&long);
        assert_eq!(cut.chars().count(), 202, "保留头尾各 100 字加省略号");
        assert_eq!(cut, format!("{}……{}", "あ".repeat(100), "あ".repeat(100)));
        assert_eq!(truncate_middle("短い文"), "短い文");
        assert_eq!(
            truncate_middle(&"い".repeat(200)),
            "い".repeat(200),
            "恰好不超长时不截断"
        );
    }
}
