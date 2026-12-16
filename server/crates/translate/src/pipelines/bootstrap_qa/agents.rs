use std::sync::Arc;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use common::config::Config;
use common::error::AppResult;
use crate::llm_client::{LlmClient, LlmMessage, LlmRequest};

/// Agent 上下文：每次 agent 调用接收的输入
#[derive(Debug, Clone)]
pub struct AgentContext {
    pub prompt: String,
    pub metadata: serde_json::Value,
}

/// Agent 输出：每次 agent 调用产生的结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentOutput {
    pub content: String,
    pub metadata: serde_json::Value,
}

/// 固定职责 agent trait。所有精翻 agent 实现此 trait。
#[async_trait]
pub trait TranslationAgent: Send + Sync {
    async fn run(&self, ctx: &AgentContext) -> AppResult<AgentOutput>;
    fn role(&self) -> &str;
}

use crate::pipelines::bootstrap_qa::types::{
    QaIssue, QaIssueKind, QaReport, Segment, TranslationOutput,
};

use crate::pipelines::bootstrap_qa::bootstrap::SourceLanguage;

/// 判断人物原文 name 是否需要 QA「未译」检查（CharacterNotTranslated）。
///
/// 日文人物名分两类，contains(原文) 检查的命运完全不同：
/// - 假名/带敬语名（如「小佐内さん」「小鳩くん」）：中文译文会译出（さん→同学），
///   译文不该再含原文 さん → contains 检查有意义 → **需检查**。
/// - 纯 CJK 汉字名（如「古城春臣」「田坂瑠璃子」「佐伯」）：中文译文原样保留同样汉字
///   （汉字中文可直接读，不需翻译），contains(原文) 在正确译文里必然命中 → 无法区分
///   「译对了」和「没译」→ **必须跳过，否则误报**。
///
/// 判据：name 含片假名/平假名/拉丁字母 → 可能需翻译 → 检查；纯 CJK 汉字 → 跳过。
fn character_name_needs_check(name: &str) -> bool {
    name.chars().any(|c| matches!(c,
        '\u{3040}'..='\u{309F}' |  // 平假名（さん/くん/ちゃん 等敬语）
        '\u{30A0}'..='\u{30FF}' |  // 片假名（外来语人名）
        'a'..='z' | 'A'..='Z'      // 拉丁字母
    ))
}

/// 按 source_language 取源语言特定规则段（编译期 map，match 实现）。
fn source_specific_rules(lang: SourceLanguage) -> &'static str {
    use crate::pipelines::bootstrap_qa::bootstrap::SourceLanguage;
    match lang {
        SourceLanguage::Japanese => "日语敬称必须译成中文，严禁罗马音保留：さん→同学/小姐、くん→同学、ちゃん→小、先生→老师、様→大人。",
        SourceLanguage::English | SourceLanguage::Chinese | SourceLanguage::Other => "",
    }
}

/// 构造 translator 的 system prompt（language-aware：common 规则 + source 特定规则）。抽成自由函数便于对 prompt 文本做断言。
fn translator_system_prompt(
    target_lang: &str,
    source_lang: SourceLanguage,
    book_prefix: &str,
    chapter_prefix: &str,
) -> String {
    let common = concat!(
        "Rules:\n",
        "- 对话统一用「」。\n",
        "- 专名策略：英文专有名词可保留原文；非英文专名必译；无明显中文译名时用英文；人物名必须译成中文。\n",
        "- Glossary 中的术语必须使用 target_term；角色对话语气参考已知角色信息中的 voice。\n",
        "- Output ONLY a JSON object: {\"sections\":[{\"id\":...,\"translation\":...}]} matching input section ids.",
    );
    let specific = source_specific_rules(source_lang);
    format!(
        "You are a literary translator. Target language: {target_lang}.\n\
         Translate each section, keeping the section ids and order.\n\n\
         {common}\n\nSource-specific:\n{specific}\n\n\
         {book_prefix}\n\nChapter summary: {chapter_prefix}"
    )
}

/// section 翻译 agent：调 LLM（response_format strict，per-section id 对齐）
pub struct TranslatorAgent {
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
    schema: serde_json::Value, // TranslationOutput 的 JSON Schema，启动时缓存
    /// 所属任务的取消令牌：触发时 LlmClient 丢弃进行中的请求、停止重试。
    cancel: Option<CancellationToken>,
    /// 流水线固定请求参数（temperature）。
    extra_param_overlay: serde_json::Value,
}

impl TranslatorAgent {
    pub fn new(
        llm_client: Arc<LlmClient>,
        config: Arc<Config>,
        cancel: Option<CancellationToken>,
        temperature: f32,
    ) -> Self {
        // 序列化真失败时记告警、用空 schema 往下走，不让任务线程 panic
        let schema = serde_json::to_value(schemars::schema_for!(
            crate::pipelines::bootstrap_qa::types::TranslationOutput
        ))
        .unwrap_or_else(|err| {
            tracing::warn!(error = %err, "TranslationOutput schema serialization failed");
            serde_json::Value::Null
        });
        Self {
            llm_client,
            config,
            schema,
            cancel,
            extra_param_overlay: serde_json::json!({ "temperature": temperature }),
        }
    }

    /// 翻译一个 segment。返回 per-section 译文（id 对齐）。
    /// `book_prefix` / `chapter_prefix` 来自 ContextBuilder；`left_context` 是左邻已译（可选衔接）。
    /// `qa_feedback`：repair 时传 QA 报告（首次翻译传 None）。
    pub async fn translate(
        &self,
        segment: &Segment,
        book_prefix: &str,
        chapter_prefix: &str,
        source_lang: SourceLanguage,
        left_context: Option<&str>,
        qa_feedback: Option<&str>,
    ) -> anyhow::Result<TranslationOutput> {
        let target_lang = &self.config.translation_target_language;
        let system = translator_system_prompt(target_lang, source_lang, book_prefix, chapter_prefix);
        let mut user = format!("{}\n", segment.original_text_marked());
        if let Some(lc) = left_context {
            user.push_str(&format!("\nPrevious section's translation (for continuity):\n{}\n", lc));
        }
        if let Some(fb) = qa_feedback {
            user.push_str(&format!("\nYour previous output failed QA:\n{}\nFix and re-output.\n", fb));
        }

        let mut history: Vec<LlmMessage> = vec![LlmMessage::user(user)];
        let base_history_len = history.len();

        // parse retry：complete Ok 但 JSON 非法（如未转义引号）→ 把坏输出反馈进 history 重输出。
        // network retry 已下沉到 LlmClient::complete（execute_with_retry），complete 返回 Err
        // 即真失败（含 network retry 已耗尽），此处 `?` 直接向上传。
        // history 每轮 truncate 回 base 再 push 反馈，保证只含"base + 单轮反馈"，不随轮次膨胀。
        const MAX_PARSE_RETRIES: usize = 3;
        let mut parse_fails: usize = 0;
        let mut last_bad: Option<String> = None;
        let mut last_err: Option<String> = None;

        loop {
            // 上一轮 parse 失败 → 把坏输出反馈进 history
            if let (Some(bad), Some(err)) = (last_bad.as_ref(), last_err.as_ref()) {
                history.truncate(base_history_len);
                history.push(LlmMessage::assistant(bad.clone()));
                history.push(LlmMessage::user(format!(
                    "Your previous response was not valid JSON:\n  {err}\n\n\
                     Common causes — check which applies to your output:\n\
                     - Trailing characters after the closing }} (remove anything after the JSON object)\n\
                     - Unescaped \" inside a string value (escape as \\\")\n\
                     - Missing comma between fields\n\n\
                     Re-output ONLY a single valid JSON object, same section ids and order:\n\
                     {{\"sections\":[{{\"id\":...,\"translation\":...}}]}}"
                )));
                tracing::warn!(parse_fails, error = %err, "translator: output not valid JSON, retrying");
            }

            let raw = self.llm_client
                .complete(LlmRequest {
                    history: &mut history,
                    system: &system,
                    fallback_system: None,       // strict 失败直接 Err（不降级，靠上层 repair）
                    schema: Some(&self.schema),
                    extra_param_overlay: Some(&self.extra_param_overlay),
                    cancel: self.cancel.as_ref(),
                })
                .await?;

            match parse_translation_output(&raw) {
                Ok(out) => return Ok(out),
                Err(e) => {
                    parse_fails += 1;
                    if parse_fails >= MAX_PARSE_RETRIES {
                        // 预览走 char boundary，避免切断中文 panic
                        let end = raw.floor_char_boundary(raw.len().min(500));
                        anyhow::bail!(
                            "translate parse failed after {} attempts: {} | last_raw_preview: {}",
                            MAX_PARSE_RETRIES, e, &raw[..end],
                        );
                    }
                    last_err = Some(e.to_string());
                    last_bad = Some(raw);
                }
            }
        }
    }
}

/// 解析翻译输出，带尾部 trailing 容错。
///
/// 流式 + 第三方代理下 `response_format: json_schema(strict=true)` 不 100% 保证合法 JSON，
/// LLM 偶尔在合法对象后多吐尾部字符（如多余的 `]}`）。直接 `from_str` 会因 trailing 报错；
/// 此处先直接解析，失败则用 streaming deserializer 只取首个完整 JSON 值，忽略其后 trailing。
/// strict 漏掉的 trailing 打 warn 便于观测失效率（不阻塞）。
fn parse_translation_output(raw: &str) -> Result<TranslationOutput, serde_json::Error> {
    // 1. 直接解析（strict 正常 / 无 trailing 时走这）
    match serde_json::from_str::<TranslationOutput>(raw) {
        Ok(o) => Ok(o),
        Err(first_err) => {
            // 2. 容错：取首个完整 JSON 值，忽略其后的 trailing
            let mut iter = serde_json::Deserializer::from_str(raw)
                .into_iter::<serde_json::Value>();
            let nxt = iter.next();
            match nxt {
                Some(Ok(val)) => {
                    let consumed = iter.byte_offset();
                    if consumed < raw.len() {
                        tracing::warn!(
                            consumed_bytes = consumed,
                            raw_bytes = raw.len(),
                            "translator: strict leaked trailing, fallback parser ate it"
                        );
                    }
                    serde_json::from_value::<TranslationOutput>(val)
                }
                _ => Err(first_err), // 容错也失败（中间损坏/截断）：返回原始错误，进 parse retry
            }
        }
    }
}


/// QA 检查 agent：纯程序检查（无 LLM）
pub struct QaAgent;

impl QaAgent {
    const LENGTH_RATIO_MIN: f64 = 0.3;
    const LENGTH_RATIO_MAX: f64 = 3.0;

    pub fn check(
        &self,
        segment: &Segment,
        output: &TranslationOutput,
        glossary_source_terms: &[String],
        character_names: &[String],
    ) -> QaReport {
        let mut issues = Vec::new();

        // 1. id 集合匹配
        let expected: std::collections::HashSet<&str> = segment.section_ids().into_iter().collect();
        let actual: std::collections::HashSet<&str> =
            output.sections.iter().map(|s| s.id.as_str()).collect();
        if expected != actual {
            let missing: Vec<&&str> = expected.difference(&actual).collect();
            let extra: Vec<&&str> = actual.difference(&expected).collect();
            issues.push(QaIssue {
                kind: QaIssueKind::IdMismatch,
                detail: format!("missing={:?} extra={:?}", missing, extra),
            });
        }

        // 2. 长度比例（译文/原文，合理区间 0.3-3.0）
        let orig_chars = segment.total_original_chars();
        let trans_chars: usize = output.sections.iter().map(|s| s.translation.chars().count()).sum();
        if orig_chars > 0 {
            let ratio = trans_chars as f64 / orig_chars as f64;
            if ratio < Self::LENGTH_RATIO_MIN || ratio > Self::LENGTH_RATIO_MAX {
                issues.push(QaIssue {
                    kind: QaIssueKind::LengthRatio,
                    detail: format!("译文/原文 = {:.2}（orig={}, trans={}）", ratio, orig_chars, trans_chars),
                });
            }
        }

        // 3. 术语命中：译文不得残留 glossary 原文 term（片假名/外文）
        if !glossary_source_terms.is_empty() {
            // (term, 命中的 section_ids)；附 section_id 便于 repair 定位
            let mut retained: Vec<(String, Vec<String>)> = Vec::new();
            for term in glossary_source_terms {
                // 长度 < 2 跳过：避免单字符外文 term 误匹配正常译文（spec §7 风险兜底）
                if term.chars().count() < 2 {
                    continue;
                }
                let hits: Vec<String> = output
                    .sections
                    .iter()
                    .filter(|s| s.translation.contains(term.as_str()))
                    .map(|s| s.id.clone())
                    .collect();
                if !hits.is_empty() {
                    retained.push((term.clone(), hits));
                }
            }
            if !retained.is_empty() {
                issues.push(QaIssue {
                    kind: QaIssueKind::TermMissing,
                    detail: format!("译文残留原文术语，未用译名（term, section_ids）：{:?}", retained),
                });
            }
        }

        // 4. 人物未译：译文残留 character 原文 name
        if !character_names.is_empty() {
            // (name, 命中的 section_ids)；附 section_id 便于 repair 定位
            let mut retained: Vec<(String, Vec<String>)> = Vec::new();
            for name in character_names {
                // 长度 < 2 跳过：避免单字符 name 误匹配正常译文
                if name.chars().count() < 2 {
                    continue;
                }
                // 纯 CJK 汉字名（古城春臣等）跳过：中文译文原样保留同样汉字，
                // contains 必然命中正确译文，无法区分译对/没译 → 会误报
                if !character_name_needs_check(name) {
                    continue;
                }
                let hits: Vec<String> = output
                    .sections
                    .iter()
                    .filter(|s| s.translation.contains(name.as_str()))
                    .map(|s| s.id.clone())
                    .collect();
                if !hits.is_empty() {
                    retained.push((name.clone(), hits));
                }
            }
            if !retained.is_empty() {
                issues.push(QaIssue {
                    kind: QaIssueKind::CharacterNotTranslated,
                    detail: format!("译文残留人物原文（name, section_ids）：{:?}", retained),
                });
            }
        }

        if issues.is_empty() {
            QaReport::pass()
        } else {
            QaReport::fail(issues)
        }
    }
}

/// 修复 agent：带 QA 报告重译（复用 translator）
pub struct RepairAgent {
    translator: Arc<TranslatorAgent>,
}

impl RepairAgent {
    pub fn new(translator: Arc<TranslatorAgent>) -> Self {
        Self { translator }
    }

    /// 用 QA 报告作为反馈，重新翻译 segment
    pub async fn repair(
        &self,
        segment: &Segment,
        book_prefix: &str,
        chapter_prefix: &str,
        source_lang: SourceLanguage,
        left_context: Option<&str>,
        qa_report: &QaReport,
    ) -> anyhow::Result<TranslationOutput> {
        let feedback = qa_report.to_feedback();
        self.translator
            .translate(segment, book_prefix, chapter_prefix, source_lang, left_context, Some(&feedback))
            .await
    }
}

/// 章级审校 agent（骨架）
pub struct ReviewerAgent;

#[async_trait]
impl TranslationAgent for ReviewerAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("ReviewerAgent: 整章人称/称谓/口吻/专名一致性审校")
    }
    fn role(&self) -> &str { "reviewer" }
}

/// 术语裁决 agent（骨架）
pub struct GlossaryCuratorAgent;

#[async_trait]
impl TranslationAgent for GlossaryCuratorAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("GlossaryCuratorAgent: 章内术语提案裁决")
    }
    fn role(&self) -> &str { "glossary_curator" }
}

/// 全书 bootstrap agent（骨架）
pub struct BootstrapAgent;

#[async_trait]
impl TranslationAgent for BootstrapAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("BootstrapAgent: 扫全书抽人物表/专名表/文风/摘要")
    }
    fn role(&self) -> &str { "bootstrap" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipelines::bootstrap_qa::types::*;

    fn seg_with(ids: &[&str]) -> Segment {
        Segment {
            sections: ids
                .iter()
                .enumerate()
                .map(|(i, id)| (i, id.to_string(), format!("原文{}", id)))
                .collect(),
        }
    }

    #[test]
    fn qa_passes_when_all_ids_present() {
        let seg = seg_with(&["s0", "s1"]);
        let out = TranslationOutput {
            sections: vec![
                TranslatedSection { id: "s0".into(), translation: "译文0".into() },
                TranslatedSection { id: "s1".into(), translation: "译文1".into() },
            ],
        };
        let report = QaAgent.check(&seg, &out, &[], &[]);
        assert!(report.passed);
    }

    #[test]
    fn qa_fails_on_missing_id() {
        let seg = seg_with(&["s0", "s1"]);
        let out = TranslationOutput {
            sections: vec![
                TranslatedSection { id: "s0".into(), translation: "译文0".into() },
            ],
        };
        let report = QaAgent.check(&seg, &out, &[], &[]);
        assert!(!report.passed);
        assert!(report.issues.iter().any(|i| matches!(i.kind, QaIssueKind::IdMismatch)));
    }

    #[test]
    fn qa_fails_on_extra_id() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![
                TranslatedSection { id: "s0".into(), translation: "译文0".into() },
                TranslatedSection { id: "s9".into(), translation: "extra".into() },
            ],
        };
        let report = QaAgent.check(&seg, &out, &[], &[]);
        assert!(!report.passed);
    }

    #[test]
    fn qa_fails_on_length_ratio_too_short() {
        let seg = seg_with(&["s0"]); // 原文 ~3 字符（"原文s0"）
        let out = TranslationOutput {
            sections: vec![TranslatedSection { id: "s0".into(), translation: "x".into() }], // 1 字符，比例 <0.3
        };
        let report = QaAgent.check(&seg, &out, &[], &[]);
        assert!(!report.passed);
    }

    #[test]
    fn qa_fails_on_id_misalignment() {
        // 错位：输出了不存在的 id 同时漏了真正的 id（missing + extra 都非空）
        let seg = seg_with(&["s0", "s1"]);
        let out = TranslationOutput {
            sections: vec![
                TranslatedSection { id: "s0".into(), translation: "译文0".into() },
                TranslatedSection { id: "so".into(), translation: "译文错位".into() }, // so≠s1
            ],
        };
        let report = QaAgent.check(&seg, &out, &[], &[]);
        assert!(!report.passed);
        let id_issue = report.issues.iter().find(|i| matches!(i.kind, QaIssueKind::IdMismatch));
        assert!(id_issue.is_some(), "应有 IdMismatch issue");
        let detail = id_issue.unwrap().detail.as_str();
        assert!(detail.contains("s1"), "missing 应含 s1: {}", detail);  // s1 是 missing
        assert!(detail.contains("so"), "extra 应含 so: {}", detail);   // so 是 extra
    }

    #[test]
    fn qa_fails_on_length_ratio_too_long() {
        // 原文短、译文过长 → ratio > 3.0
        let seg = Segment {
            sections: vec![(0, "s0".into(), "短".into())], // 1 字符
        };
        let out = TranslationOutput {
            sections: vec![TranslatedSection { id: "s0".into(), translation: "很长很长的译文内容".into() }], // 9 字符，ratio=9.0
        };
        let report = QaAgent.check(&seg, &out, &[], &[]);
        assert!(!report.passed);
        assert!(report.issues.iter().any(|i| matches!(i.kind, QaIssueKind::LengthRatio)));
    }

    #[test]
    fn qa_passes_length_in_normal_range() {
        // ratio 落在 [0.3, 3.0] → 不触发 LengthRatio
        let seg = Segment {
            sections: vec![(0, "s0".into(), "原文四个字".into())], // 5 字符
        };
        let out = TranslationOutput {
            sections: vec![TranslatedSection { id: "s0".into(), translation: "译文五个字哦".into() }], // 6 字符，ratio=1.2
        };
        let report = QaAgent.check(&seg, &out, &[], &[]);
        assert!(report.passed, "ratio=1.2 应在正常区间，但 issues={:?}", report.issues);
    }

    #[test]
    fn translator_system_prompt_requires_glossary_target_term() {
        // 直接断言抽出的 translator_system_prompt 输出含强制译名指令（新 common 文本）
        let s = translator_system_prompt(
            "Chinese",
            crate::pipelines::bootstrap_qa::bootstrap::SourceLanguage::Other,
            "Glossary:\nタバスコ → 塔巴斯科",
            "summary",
        );
        assert!(
            s.contains("人物名必须译成中文"),
            "prompt common 段应含人物名必须译成中文: {s}"
        );
    }

    #[test]
    fn qa_fails_when_translation_retains_source_term() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![TranslatedSection {
                id: "s0".into(),
                translation: "我用了タバスコ辣椒酱".into(), // 残留原文 term
            }],
        };
        let report = QaAgent.check(&seg, &out, &["タバスコ".into()], &[]);
        assert!(!report.passed);
        assert!(
            report.issues.iter().any(|i| matches!(i.kind, QaIssueKind::TermMissing)),
            "残留原文 term 应触发 TermMissing: {:?}", report.issues
        );
    }

    #[test]
    fn qa_passes_when_translation_uses_target_term() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![TranslatedSection {
                id: "s0".into(),
                translation: "我用了塔巴斯科辣椒酱".into(), // 用译名，无残留
            }],
        };
        let report = QaAgent.check(&seg, &out, &["タバスコ".into()], &[]);
        assert!(report.passed, "用译名不应触发 TermMissing: {:?}", report.issues);
    }

    #[test]
    fn qa_term_missing_empty_glossary_is_no_op() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![TranslatedSection {
                id: "s0".into(),
                translation: "任意译文".into(),
            }],
        };
        let report = QaAgent.check(&seg, &out, &[], &[]); // 空 glossary
        assert!(report.passed);
    }

    #[test]
    fn qa_term_missing_skips_single_char_terms() {
        // 单字符 term 跳过 contains 检查，避免误匹配正常译文（spec §7 风险兜底）
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![TranslatedSection {
                id: "s0".into(),
                translation: "正常译文".into(),
            }],
        };
        let report = QaAgent.check(&seg, &out, &["ア".into()], &[]);
        assert!(report.passed, "单字符 term 应跳过不误报: {:?}", report.issues);
    }

    #[test]
    fn source_specific_rules_japanese_has_honorifics() {
        use crate::pipelines::bootstrap_qa::bootstrap::SourceLanguage;
        let r = super::source_specific_rules(SourceLanguage::Japanese);
        assert!(r.contains("さん") && r.contains("同学"), "日文段应有敬称规则: {r}");
    }

    #[test]
    fn translator_system_prompt_is_language_aware() {
        use crate::pipelines::bootstrap_qa::bootstrap::SourceLanguage;
        let p = super::translator_system_prompt(
            "Chinese",
            SourceLanguage::Japanese,
            "Glossary:\nタバスコ → 塔巴斯科",
            "summary",
        );
        // common 段（跨源语言）
        assert!(p.contains("「」"), "common 应含对话符号: {p}");
        assert!(p.contains("人物名必须译成中文"));
        // source 特定段（日文）
        assert!(p.contains("さん→同学"));
    }

    #[test]
    fn translator_system_prompt_english_has_no_honorifics() {
        use crate::pipelines::bootstrap_qa::bootstrap::SourceLanguage;
        let p = super::translator_system_prompt(
            "Chinese", SourceLanguage::English, "Glossary:", "summary",
        );
        assert!(!p.contains("さん→同学"), "英文段不应含日文敬称: {p}");
    }

    #[test]
    fn qa_fails_when_translation_retains_character_name() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![TranslatedSection {
                id: "s0".into(),
                translation: "小佐内さん忽然说话".into(),  // 残留人物原文 name
            }],
        };
        let report = QaAgent.check(&seg, &out, &[], &["小佐内さん".into()]);
        assert!(!report.passed);
        assert!(report.issues.iter().any(|i| matches!(i.kind, QaIssueKind::CharacterNotTranslated)));
    }

    #[test]
    fn qa_passes_when_character_translated() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![TranslatedSection {
                id: "s0".into(),
                translation: "小佐内同学忽然说话".into(),  // 译成中文
            }],
        };
        let report = QaAgent.check(&seg, &out, &[], &["小佐内さん".into()]);
        assert!(report.passed, "译成中文不应触发: {:?}", report.issues);
    }

    #[test]
    fn character_name_needs_check_for_kana_or_latin() {
        use super::character_name_needs_check;
        // 含假名/拉丁的 name 需检查（可能要翻译敬称/外来语）
        assert!(character_name_needs_check("小佐内さん"), "含平假名さん→检查");
        assert!(character_name_needs_check("小鳩くん"), "含平假名くん→检查");
        assert!(character_name_needs_check("ORCA"), "拉丁→检查");
    }

    #[test]
    fn character_name_needs_check_skips_pure_cjk_han() {
        use super::character_name_needs_check;
        // 纯 CJK 汉字名：中文译文原样保留同样汉字，contains 必命中正确译文 → 跳过防误报
        assert!(!character_name_needs_check("古城春臣"));
        assert!(!character_name_needs_check("田坂瑠璃子"));
        assert!(!character_name_needs_check("佐伯"));
    }
}
