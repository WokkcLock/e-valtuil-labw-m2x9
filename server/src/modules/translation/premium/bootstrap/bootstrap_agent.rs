use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::modules::translation::llm_client::{LlmClient, LlmMessage, LlmRequest};

const MAX_RETRIES: usize = 5;

static SYSTEM_PROMPT: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(build_system_prompt);

fn build_system_prompt() -> String {
    let schema = schemars::schema_for!(BootstrapState);
    let schema_json = serde_json::to_string_pretty(&schema)
        .expect("BootstrapState schema serialization failed");

    format!(
        r#"You are a literary analyst running an incremental analysis pipeline.

You will receive:
1. The current analysis state (JSON), or a notice that this is the first section.
2. A new section of text to analyze.

Your task: merge findings from the new section into the existing state and output the COMPLETE updated JSON.

Output ONLY valid JSON (no markdown fences, no commentary). Schema:

{schema}

Rules:
- Output the FULL updated JSON every time. Merge, do not diff.
- Refine earlier entries as you gain more evidence. Correct earlier mistakes.
- Deduplicate characters and terms that refer to the same entity.
- Update `chapter_summary` to reflect the cumulative narrative so far.
- Extract only what the text evidences. Do not fabricate.
- Keep characters ≤ 20 entries, terminology ≤ 30 entries.
- Be concise. This JSON will be injected as translation context; every token counts."#,
        schema = schema_json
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
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CharacterEntry {
    /// Character name in the original language
    pub name: String,
    /// protagonist | antagonist | supporting | minor
    pub role: String,
    /// 1-2 sentence personality and role description
    pub traits: String,
    /// Other names, nicknames, or titles for this character
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TerminologyEntry {
    /// Proper noun or domain-specific term in the original language
    pub term: String,
    /// location | artifact | ability | organization | concept | title | other
    pub category: String,
    /// Brief explanation based on textual evidence
    pub description: String,
}

/// Bootstrap 过程中的完整内部状态
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
pub struct BootstrapState {
    /// Detected language of the original text (e.g. "Japanese", "Chinese")
    #[serde(default)]
    pub source_language: String,
    /// Literary genre (e.g. fantasy, romance, thriller, sci-fi, literary fiction)
    #[serde(default)]
    pub genre: String,
    /// Dominant tone (e.g. serious, humorous, dark, whimsical)
    #[serde(default)]
    pub tone: String,
    /// Narration style (e.g. first-person, third-person limited, third-person omniscient)
    #[serde(default)]
    pub narration: String,
    /// Named characters with speaking lines or significant mentions; up to 20 entries
    #[serde(default)]
    pub characters: Vec<CharacterEntry>,
    /// Proper nouns and domain terms requiring consistent translation; up to 30 entries
    #[serde(default)]
    pub terminology: Vec<TerminologyEntry>,
    /// 2-3 sentences summarizing the setting and key world rules
    #[serde(default)]
    pub worldbuilding: String,
    /// Translation-relevant observations: honorifics, dialect, register shifts, poetry or song patterns
    #[serde(default)]
    pub style_notes: String,
    /// Cumulative narrative summary across all sections processed so far (updated each section)
    #[serde(default)]
    pub chapter_summary: String,
    /// Unresolved ambiguities or low-confidence inferences noted during analysis
    #[serde(default)]
    pub open_questions: Vec<String>,
    /// Recurring motifs, symbols, or thematic patterns observed
    #[serde(default)]
    pub motifs: Vec<String>,
}

/// 最终对外暴露的 bootstrap 分析结果（BootstrapState 的关键子集）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootstrapAnalysis {
    pub source_language: String,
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

// ---------------------------------------------------------------------------
// Agent
// ---------------------------------------------------------------------------

pub struct BootStrapAgent {
    llm_client: Arc<LlmClient>,
    /// 跨章节持久化的分析状态，每 section 成功后更新
    state: Option<BootstrapState>,
    chapters_done: usize,
}

impl BootStrapAgent {
    pub fn new(llm_client: Arc<LlmClient>) -> Self {
        Self { llm_client, state: None, chapters_done: 0 }
    }

    /// 从已有的 BootstrapState 恢复（断点续传）
    pub fn new_with_state(llm_client: Arc<LlmClient>, state: Option<BootstrapState>) -> Self {
        Self { llm_client, state, chapters_done: 0 }
    }

    /// 获取当前分析状态的引用（用于 checkpoint 存盘）
    pub fn state(&self) -> Option<&BootstrapState> {
        self.state.as_ref()
    }

    /// 处理一章：接收该章所有 section 原文列表，逐个更新 state。
    /// 每个 section 独立一次 LLM 调用，调用结束后历史上下文丢弃，只保留更新后的 state。
    pub async fn run_chapter(&mut self, sections: Vec<String>) -> anyhow::Result<()> {
        let chapter_idx = self.chapters_done;
        tracing::debug!(
            chapter_idx,
            section_count = sections.len(),
            "bootstrap: starting chapter"
        );

        for (sec_idx, section_text) in sections.iter().enumerate() {
            self.run_section(chapter_idx, sec_idx, section_text).await?;
        }

        self.chapters_done += 1;
        tracing::debug!(chapter_idx, "bootstrap: chapter done");
        Ok(())
    }

    /// 处理单个 section。每次重新构造 [system, user(state+section)]，
    /// retry 时追加纠错 turn，成功后整个对话丢弃，只保留新 state。
    pub async fn run_section(
        &mut self,
        chapter_idx: usize,
        sec_idx: usize,
        section_text: &str,
    ) -> anyhow::Result<()> {
        tracing::debug!(
            chapter_idx,
            sec_idx,
            section_chars = section_text.chars().count(),
            "bootstrap: processing section"
        );

        let user_content = match &self.state {
            Some(s) => format!(
                "Current analysis state:\n```json\n{}\n```\n\nNew section to analyze:\n\n{}",
                serde_json::to_string_pretty(s)?,
                section_text
            ),
            None => format!(
                "No previous analysis (first section).\n\nSection to analyze:\n\n{}",
                section_text
            ),
        };

        // 稳定前缀：system 固定 → KV cache 命中
        // state_json 在单 section retry 期间不变 → 也命中
        let base = [
            LlmMessage::system(SYSTEM_PROMPT.as_str()),
            LlmMessage::user(user_content),
        ];

        let mut extra: Vec<LlmMessage> = Vec::new();
        let mut last_bad: Option<String> = None;
        let mut last_err: Option<String> = None;

        for attempt in 0..MAX_RETRIES {
            if let (Some(bad), Some(err)) = (&last_bad, &last_err) {
                extra.push(LlmMessage::assistant(bad.clone()));
                extra.push(LlmMessage::user(format!(
                    "Your response failed JSON validation: {err}\n\
                     Output ONLY valid JSON matching the schema. No markdown, no commentary.",
                )));
                tracing::debug!(chapter_idx, sec_idx, attempt, "bootstrap: retrying section");
            }

            // 只在调用时组装完整 messages，不存储
            let messages: Vec<LlmMessage> = base.iter().cloned().chain(extra.iter().cloned()).collect();
            let request = LlmRequest::new(messages);
            let raw = self.llm_client.complete(&request).await?;

            tracing::debug!(
                chapter_idx,
                sec_idx,
                attempt,
                response_chars = raw.chars().count(),
                "bootstrap: LLM response received"
            );

            match parse_state(&raw) {
                Ok(new_state) => {
                    tracing::debug!(
                        chapter_idx,
                        sec_idx,
                        characters = new_state.characters.len(),
                        terminology = new_state.terminology.len(),
                        "bootstrap: state updated"
                    );
                    self.state = Some(new_state);
                    return Ok(());
                }
                Err(e) => {
                    tracing::warn!(chapter_idx, sec_idx, attempt, error = %e, "bootstrap: JSON parse failed");
                    last_bad = Some(raw);
                    last_err = Some(e.to_string());
                }
            }
        }

        anyhow::bail!(
            "bootstrap ch{} sec{} JSON parse failed after {} retries: {}",
            chapter_idx,
            sec_idx,
            MAX_RETRIES,
            last_err.unwrap_or_default()
        )
    }

    pub fn build_bootstrap_analysis(self) -> Option<BootstrapAnalysis> {
        tracing::debug!(chapters_done = self.chapters_done, "bootstrap: finalizing");
        self.state.map(BootstrapAnalysis::from)
    }
}

fn parse_state(raw: &str) -> anyhow::Result<BootstrapState> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<BootstrapState>(trimmed) {
        return Ok(v);
    }
    let stripped = trimmed
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    Ok(serde_json::from_str::<BootstrapState>(stripped)?)
}
