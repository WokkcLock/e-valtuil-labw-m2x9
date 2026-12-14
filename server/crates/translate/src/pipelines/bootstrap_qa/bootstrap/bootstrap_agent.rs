use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use common::config::Config;
use crate::llm_client::{LlmClient, LlmMessage, LlmRequest};

const MAX_RETRIES: usize = 5;

/// 源文本语言。用于 translator system prompt 按语言拼接规则段。
/// `#[serde(other)]` 兜底未知字符串为 Other，兼容 LLM 偶发产出非枚举值。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq, Hash)]
pub enum SourceLanguage {
    Japanese,
    English,
    Chinese,
    #[default]
    #[serde(other)]
    Other,
}

impl SourceLanguage {
    /// 序列化为字符串供落库（novels.source_language 列）。
    pub fn as_db_str(&self) -> &'static str {
        match self {
            SourceLanguage::Japanese => "Japanese",
            SourceLanguage::English => "English",
            SourceLanguage::Chinese => "Chinese",
            SourceLanguage::Other => "Other",
        }
    }
}

impl std::fmt::Display for SourceLanguage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_db_str())
    }
}

/// Phase 1（strict）用：任务 + 字段说明，不含 JSON Schema 文本、不含防御文案。
/// strict 由 response_format 在解码层强制合规，无需 prompt 提示 schema/防御。
fn build_system_prompt_strict(target_language: &str) -> String {
    format!(
        r#"You are a literary analyst running an incremental analysis pipeline.
You will receive:
1. The current analysis state (JSON), or a notice that this is the first section.
2. A new section of text to analyze.

target_language: {target_lang}
Your task: merge findings from the new section into the existing state and output the COMPLETE updated JSON.

# Output format

Output ONLY a JSON object whose TOP-LEVEL fields are EXACTLY:
  source_language, genre, tone, narration, characters, terminology,
  worldbuilding, style_notes, chapter_summary, open_questions, motifs

# Rules

- source_language MUST be one of: Japanese, English, Chinese, Other.
- For every character, provide voice: a brief description of that character's speech style / tone / register, written in target_language.
- For every terminology entry's target_term: translate non-English proper nouns; KEEP English proper nouns as-is when there is no natural Chinese rendering (e.g. a magazine name like ORCA); ALWAYS translate character names into Chinese.
- For every terminology entry, provide target_term: a translation of the term into target_language. Prefer official/common Chinese translations; otherwise transliterate or translate by meaning. Never leave the original form (e.g. katakana) as the target_term.
- style_notes describes tone/register/narrative voice ONLY. It MUST NOT contain translation directives such as "keep original" or "preserve katakana".
- Output the FULL updated JSON every time. Merge, do not diff.
- Refine earlier entries as you gain more evidence. Correct earlier mistakes.
- Deduplicate characters and terms that refer to the same entity.
- Update `chapter_summary` to reflect the cumulative narrative so far.
- Extract only what the text evidences. Do not fabricate.
- Keep characters ≤ 20 entries, terminology ≤ 30 entries.
- Be concise. This JSON will be injected as translation context; every token counts.
- No markdown fences, no commentary outside the JSON object."#,
        target_lang = target_language,
    )
}

/// Phase 2（fallback）用：任务 + 字段说明 + 完整 JSON Schema + 防御文案。
/// schema 由调用方传入（BootStrapAgent 缓存），不再内部 schema_for!。
fn build_system_prompt_fallback(target_language: &str, schema: &serde_json::Value) -> String {
    // schema 一定能序列化；真失败了宁可少这一段文本，也不让任务线程 panic
    let schema_json = serde_json::to_string_pretty(schema).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "BootstrapState schema serialization failed");
        String::new()
    });
    format!(
        r#"You are a literary analyst running an incremental analysis pipeline.
You will receive:
1. The current analysis state (JSON), or a notice that this is the first section.
2. A new section of text to analyze.

target_language: {target_lang}
Your task: merge findings from the new section into the existing state and output the COMPLETE updated JSON.

# JSON Schema (for reference only — do NOT echo this in your output)

{schema}

# Critical: output format

Output ONLY a JSON object whose TOP-LEVEL fields are EXACTLY:
  source_language, genre, tone, narration, characters, terminology,
  worldbuilding, style_notes, chapter_summary, open_questions, motifs

FORBIDDEN top-level keys (these belong to the schema, NOT to your output):
  `$schema`, `title`, `description`, `type`, `properties`, `required`,
  `additionalProperties`, `$id`, `$ref`

DO NOT wrap your values inside a `properties` object — values must live at the
TOP LEVEL of the JSON, not nested under any wrapper key.

If your previous response was rejected, it is almost always because you echoed
the schema structure instead of producing an instance. Fix by flattening all
fields to the top level.

# Rules

- source_language MUST be one of: Japanese, English, Chinese, Other.
- For every character, provide voice: a brief description of that character's speech style / tone / register, written in target_language.
- For every terminology entry's target_term: translate non-English proper nouns; KEEP English proper nouns as-is when there is no natural Chinese rendering (e.g. a magazine name like ORCA); ALWAYS translate character names into Chinese.
- For every terminology entry, provide target_term: a translation of the term into target_language. Prefer official/common Chinese translations; otherwise transliterate or translate by meaning. Never leave the original form (e.g. katakana) as the target_term.
- style_notes describes tone/register/narrative voice ONLY. It MUST NOT contain translation directives such as "keep original" or "preserve katakana".
- Output the FULL updated JSON every time. Merge, do not diff.
- Refine earlier entries as you gain more evidence. Correct earlier mistakes.
- Deduplicate characters and terms that refer to the same entity.
- Update `chapter_summary` to reflect the cumulative narrative so far.
- Extract only what the text evidences. Do not fabricate.
- Keep characters ≤ 20 entries, terminology ≤ 30 entries.
- Be concise. This JSON will be injected as translation context; every token counts.
- No markdown fences, no commentary outside the JSON object."#,
        target_lang = target_language,
        schema = schema_json,
    )
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// fetch_chapter_sections 的结构化返回：每个 segment 带源 section ID
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterSegment {
    /// 合并进本段的源 section ID 列表
    pub section_ids: Vec<String>,
    /// 合并后的文本内容
    pub text: String,
}

/// 精翻任务的 checkpoint 快照，存储在 translation_jobs.checkpoint_json
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CheckpointState {
    /// 当前正在处理的 chapter_id（None = 尚未开始或已完成）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_chapter_id: Option<String>,
    /// 最后一个完成处理的 section_id（用于在 chapter 内定位恢复点）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_completed_section_id: Option<String>,
    /// LLM 分析状态（传给 LLM 时只序列化此字段，控制信息不传入）
    #[serde(default)]
    pub analysis: BootstrapState,
    /// bootstrap 是否已完成（do_bootstrap 跑完所有采样章节 + finish_bootstrap 后置 true）。
    /// do_bootstrap 开头检查：true 则幂等跳过，避免重跑 LLM 分析。
    /// recover_incomplete_jobs 只重置 status 不动 checkpoint，故崩溃重启后此标记保留。
    #[serde(default)]
    pub bootstrap_completed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CharacterEntry {
    /// Character name. Keep verbatim in the original language; do NOT translate.
    pub name: String,
    /// Character role. Use one of the English identifiers: protagonist | antagonist | supporting | minor.
    pub role: String,
    /// 1-2 sentence personality and role description. Write in target_lang.
    pub traits: String,
    /// Other names, nicknames, or titles. Keep verbatim in the original language; do NOT translate.
    /// Optional by default: Not all characters have aliases; treat as empty array when missing
    #[serde(default)]
    pub aliases: Vec<String>,
    /// 该角色的说话方式/语气/用词风格（target_lang 写）。translator 据此区分人物语气。
    pub voice: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TerminologyEntry {
    /// Proper noun or domain-specific term. Keep verbatim in the original language; do NOT translate.
    pub term: String,
    /// 该术语在 target_lang 下的标准译名。优先官方/通用中文译名，否则音译或意译。
    /// 不得保留原文形式（如片假名）。
    pub target_term: String,
    /// Category. Use one of the English identifiers: location | artifact | ability | organization | concept | title | other.
    pub category: String,
    /// Brief explanation based on textual evidence. Write in target_lang.
    pub description: String,
}

//Bootstrap 过程中的完整内部状态
//
//反序列化严格模式：所有顶层字段必填，不允许 `#[serde(default)]` 兜底。
//设计意图：LLM 若返回不完整 / schema-echo / 字段名错误，
//必须在 `parse_state` 立刻失败触发 run_segment 的 retry 循环，
//而不是静默落入 `BootstrapState::default()` 导致 checkpoint 全空。
//`Default` 仅用于初始化 `CheckpointState`，不参与反序列化。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
pub struct BootstrapState {
    /// Detected language of the source text.
    pub source_language: SourceLanguage,
    /// Literary genre (e.g. fantasy, romance, thriller, sci-fi, literary fiction). Write in target_lang.
    pub genre: String,
    /// Dominant tone (e.g. serious, humorous, dark, whimsical). Write in target_lang.
    pub tone: String,
    /// Narration style (e.g. first-person, third-person limited, third-person omniscient). Write in target_lang.
    pub narration: String,
    /// Named characters with speaking lines or significant mentions; up to 20 entries.
    pub characters: Vec<CharacterEntry>,
    /// Proper nouns and domain terms requiring consistent translation; up to 30 entries.
    pub terminology: Vec<TerminologyEntry>,
    /// 2-3 sentences summarizing the setting and key world rules. Write in target_lang.
    pub worldbuilding: String,
    /// Translation-relevant observations: honorifics, dialect, register shifts, poetry or song patterns. Write in target_lang.
    pub style_notes: String,
    /// Cumulative narrative summary across all sections processed so far (updated each section). Write in target_lang.
    pub chapter_summary: String,
    /// Unresolved ambiguities or low-confidence inferences noted during analysis. Write each entry in target_lang.
    pub open_questions: Vec<String>,
    /// Recurring motifs, symbols, or thematic patterns observed. Write each entry in target_lang.
    pub motifs: Vec<String>,
}

/// 最终对外暴露的 bootstrap 分析结果（BootstrapState 的关键子集）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootstrapAnalysis {
    pub source_language: SourceLanguage,
    pub genre: String,
    pub tone: String,
    pub narration: String,
    pub characters: Vec<CharacterEntry>,
    pub terminology: Vec<TerminologyEntry>,
    pub worldbuilding: String,
    pub style_notes: String,
}

impl From<BootstrapState> for BootstrapAnalysis {
    fn from(s: BootstrapState) -> Self {
        Self {
            source_language: s.source_language,
            genre: s.genre,
            tone: s.tone,
            narration: s.narration,
            characters: s.characters,
            terminology: s.terminology,
            worldbuilding: s.worldbuilding,
            style_notes: s.style_notes,
        }
    }
}

fn gen_user_text(state: &BootstrapState, segement_text: &str) -> anyhow::Result<String> {
    if state.characters.is_empty() && state.terminology.is_empty() && state.motifs.is_empty() {
        // 暂时只判断这个条件
        Ok(format!(
            "No previous analysis (first section).\n\nSection to analyze:\n\n{}",
            segement_text
        ))
    } else {
        Ok(format!(
            "Current analysis state:\n```json\n{}\n```\n\nNew section to analyze:\n\n{}",
            serde_json::to_string_pretty(state)?,
            segement_text
        ))
    }
}

// ---------------------------------------------------------------------------
// Agent
// ---------------------------------------------------------------------------

pub struct BootStrapAgent {
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
    /// 启动时缓存 BootstrapState 的 JSON Schema，所有 run_segment 复用（避免每次 schema_for!）。
    schema: serde_json::Value,
}

impl BootStrapAgent {
    /// 从已有的 BootstrapState 恢复（断点续传）
    pub fn new(llm_client: Arc<LlmClient>, config: Arc<Config>) -> Self {
        // schema_for! 只在此执行一次（运行时类型反射，昂贵）。
        // 序列化真失败时记告警、用空 schema 往下走：错误会以请求失败的形式暴露，而不是让任务线程 panic
        let schema =
            serde_json::to_value(schemars::schema_for!(BootstrapState)).unwrap_or_else(|err| {
                tracing::warn!(error = %err, "BootstrapState schema serialization failed");
                serde_json::Value::Null
            });
        Self {
            llm_client,
            config,
            schema,
        }
    }

    /// 调用 LLM，续写已下沉到 LlmClient::complete，此处直接调用。
    pub async fn run_segment(
        &mut self,
        chapter_idx: usize,
        segment_idx: usize,
        segment_text: &str,
        state: &mut BootstrapState,
    ) -> anyhow::Result<()> {
        tracing::debug!(
            chapter_idx,
            segment_idx,
            section_chars = segment_text.chars().count(),
            "bootstrap: processing section"
        );

        let user_content = gen_user_text(state, segment_text)?;
        // history 不含 system（system 由 LlmRequest 单独传，按 Phase 切换 strict/fallback）
        let mut llm_history: Vec<LlmMessage> = vec![LlmMessage::user(user_content)];
        let strict_prompt = build_system_prompt_strict(&self.config.translation_target_language);
        let fallback_prompt =
            build_system_prompt_fallback(&self.config.translation_target_language, &self.schema);

        let mut last_bad_json: Option<String> = None;
        let mut last_err: Option<String> = None;

        let mut attempt_count = 0;
        let mut err_msg_flag = false; // 判断history中有没有 err_json_str信息的flag
        let truncate_history_len = llm_history.len();
        while attempt_count < MAX_RETRIES {
            if let (Some(bad_json_str), Some(err)) = (last_bad_json, last_err) {
                llm_history.push(LlmMessage::assistant(bad_json_str));
                llm_history.push(LlmMessage::user(format!(
                    "Your response failed JSON validation: {}\n\
                     Output ONLY valid JSON matching the schema. No markdown, no commentary.",
                    err
                )));
                tracing::debug!(
                    chapter_idx,
                    segment_idx,
                    attempt_count,
                    "bootstrap: retrying section"
                );
            }

            let raw = match self
                .llm_client
                .complete(LlmRequest {
                    history: &mut llm_history,
                    system: &strict_prompt,
                    fallback_system: Some(&fallback_prompt),
                    schema: Some(&self.schema),
                    extra_param_overlay: None,
                })
                .await
            {
                Ok(raw_res) => raw_res,
                Err(err) => {
                    anyhow::bail!("[bootstrap_agent.run_segment] llm error: {:?}", err);
                }
            };

            tracing::debug!(
                chapter_idx,
                segment_idx,
                attempt_count,
                response_chars = raw.chars().count(),
                "bootstrap: LLM response received"
            );

            match parse_state(&raw) {
                Ok(new_state) => {
                    tracing::debug!(
                        chapter_idx,
                        segment_idx,
                        characters = new_state.characters.len(),
                        terminology = new_state.terminology.len(),
                        "bootstrap: state updated"
                    );
                    *state = new_state;
                    return Ok(());
                }
                Err(e) => {
                    tracing::warn!(chapter_idx, segment_idx, attempt_count, error = %e, "bootstrap: JSON parse failed");
                    if err_msg_flag {
                        // 上一次已经有bad_json，history删除这部分内容，减小上下文
                        llm_history.truncate(truncate_history_len);
                    }
                    err_msg_flag = true;
                    // 赋值新的last_bad_json，进入下一额循环会进入llm_history
                    last_bad_json = Some(raw);
                    last_err = Some(e.to_string());
                }
            }
            attempt_count += 1;
        }

        anyhow::bail!(
            "bootstrap ch{} sec{} JSON parse failed after {} retries: {}",
            chapter_idx,
            segment_idx,
            MAX_RETRIES,
            last_err.unwrap_or_default()
        )
    }
}

fn parse_state(raw: &str) -> anyhow::Result<BootstrapState> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    // 先解析为通用 JSON Value，再做语义校验，避免直接 from_str 时 serde 把
    // "字段全缺失" 当成正常情况静默通过（旧版本配合 #[serde(default)] 的副作用）。
    let v: serde_json::Value = serde_json::from_str(stripped)
        .map_err(|e| anyhow::anyhow!("response is not valid JSON: {}", e))?;

    // 防御性检查：拒绝 schema 回声。
    // LLM 常见失误是把 JSON Schema 自身当作响应返回（顶层出现 $schema / properties 等 meta
    // 字段，真正内容嵌在 properties 里）。这些字段在 BootstrapState 中不存在，
    // 即使 serde 严格模式下也只会以"字段缺失"报错，错误信息不够直白；
    // 这里显式识别并给出明确原因，让 retry 时的反馈消息能精准命中问题。
    if let Some(obj) = v.as_object() {
        const SCHEMA_META_KEYS: &[&str] = &[
            "$schema",
            "$id",
            "$ref",
            "properties",
            "required",
            "additionalProperties",
        ];
        let echoed: Vec<&str> = SCHEMA_META_KEYS
            .iter()
            .copied()
            .filter(|k| obj.contains_key(*k))
            .collect();
        if !echoed.is_empty() {
            anyhow::bail!(
                "response looks like a JSON Schema echo (top-level {} detected); \
                 expected a BootstrapState instance with fields at top level",
                echoed.join(", ")
            );
        }
    }

    // 严格反序列化：BootstrapState 所有顶层字段均已移除 #[serde(default)]，
    // 缺字段 / 类型不匹配 / 未知嵌套都会在此失败，触发 run_segment 的 retry 循环。
    serde_json::from_value::<BootstrapState>(v)
        .map_err(|e| anyhow::anyhow!("BootstrapState schema mismatch: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminology_entry_requires_target_term() {
        // 缺 target_term 必须反序列化失败（严格模式：保证 LLM 必须产出译名）
        let json = r#"{"term":"タバスコ","category":"concept","description":"辣椒酱"}"#;
        let res: Result<TerminologyEntry, _> = serde_json::from_str(json);
        assert!(res.is_err(), "缺 target_term 必须反序列化失败");
    }

    #[test]
    fn terminology_entry_parses_with_target_term() {
        let json = r#"{"term":"タバスコ","target_term":"塔巴斯科","category":"concept","description":"辣椒酱"}"#;
        let e: TerminologyEntry = serde_json::from_str(json).unwrap();
        assert_eq!(e.term, "タバスコ");
        assert_eq!(e.target_term, "塔巴斯科");
        assert_eq!(e.category, "concept");
    }

    #[test]
    fn strict_prompt_instructs_target_term_and_forbids_retention_directive() {
        let p = build_system_prompt_strict("Chinese");
        assert!(p.contains("target_term"), "prompt 应指示产出 target_term: {p}");
        assert!(
            p.contains("style_notes") && p.contains("MUST NOT"),
            "prompt 应约束 style_notes 不得含保留策略: {p}"
        );
    }

    #[test]
    fn fallback_prompt_instructs_target_term_and_forbids_retention_directive() {
        // fallback prompt 需要传入 schema value；用最小合法 schema 即可（只测文本包含）
        let schema = serde_json::json!({"type": "object"});
        let p = build_system_prompt_fallback("Chinese", &schema);
        assert!(p.contains("target_term"), "fallback prompt 也应指示产出 target_term: {p}");
        assert!(p.contains("MUST NOT"));
    }

    #[test]
    fn checkpoint_bootstrap_completed_defaults_false_for_legacy() {
        // 旧 checkpoint（无 bootstrap_completed 字段）应反序列化为 false，
        // 否则会被误判"已完成"而跳过 bootstrap。
        let json = r#"{"analysis":{"source_language":"Japanese","genre":"g","tone":"t","narration":"n","characters":[],"terminology":[],"worldbuilding":"","style_notes":"","chapter_summary":"","open_questions":[],"motifs":[]}}"#;
        let ck: CheckpointState = serde_json::from_str(json).unwrap();
        assert!(!ck.bootstrap_completed, "旧 checkpoint 应 default false");
    }

    #[test]
    fn checkpoint_bootstrap_completed_roundtrip() {
        let ck = CheckpointState {
            bootstrap_completed: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&ck).unwrap();
        let back: CheckpointState = serde_json::from_str(&json).unwrap();
        assert!(back.bootstrap_completed);
    }

    // ========== Task 1 测试：SourceLanguage 枚举 ==========

    #[test]
    fn source_language_enum_parses_known() {
        let j = r#""Japanese""#;
        let l: SourceLanguage = serde_json::from_str(j).unwrap();
        assert!(matches!(l, SourceLanguage::Japanese));
    }

    #[test]
    fn source_language_enum_unknown_falls_back_to_other() {
        // 未知语言字符串 → Other（#[serde(other)] 兜底，不报错）
        let j = r#""French""#;
        let l: SourceLanguage = serde_json::from_str(j).unwrap();
        assert!(matches!(l, SourceLanguage::Other));
    }

    #[test]
    fn bootstrap_state_source_language_backwards_compatible() {
        // 旧 checkpoint 里 source_language 是 "Japanese" 字符串 → 反序列化为枚举 Japanese
        let j = r#"{"source_language":"Japanese","genre":"g","tone":"t","narration":"n","characters":[],"terminology":[],"worldbuilding":"","style_notes":"","chapter_summary":"","open_questions":[],"motifs":[]}"#;
        let s: BootstrapState = serde_json::from_str(j).unwrap();
        assert!(matches!(s.source_language, SourceLanguage::Japanese));
    }

    // ========== Task 2 测试：CharacterEntry.voice 字段 ==========

    #[test]
    fn character_entry_requires_voice() {
        // 缺 voice 必须反序列化失败（严格：保证 LLM 必产语气）
        let j = r#"{"name":"小佐内さん","role":"protagonist","traits":"女生"}"#;
        let res: Result<CharacterEntry, _> = serde_json::from_str(j);
        assert!(res.is_err(), "缺 voice 必须反序列化失败");
    }

    #[test]
    fn character_entry_parses_with_voice() {
        let j = r#"{"name":"小佐内さん","role":"protagonist","traits":"女生","voice":"语气活泼带撒娇"}"#;
        let e: CharacterEntry = serde_json::from_str(j).unwrap();
        assert_eq!(e.voice, "语气活泼带撒娇");
    }

    // ========== Task 3 测试：bootstrap system prompt 加规则 ==========

    #[test]
    fn strict_prompt_guides_source_language_voice_and_proper_nouns() {
        let p = build_system_prompt_strict("Chinese");
        assert!(p.contains("source_language"), "应指示产 source_language: {p}");
        assert!(p.contains("voice"), "应指示产 voice: {p}");
        assert!(p.contains("target_term") && p.contains("English"), "专名策略应提到 English: {p}");
    }
}
