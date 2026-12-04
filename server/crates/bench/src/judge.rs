//! 三层量化裁判引擎（第 2 层 Reference-Guided MQM + 第 3 层 Pairwise 位置交换盲测）。
//!
//! 100% 复用 `translate::llm_client::LlmClient`（自带流式防乱码、限流、重试、json_schema strict）。
//! 建议使用与翻译模型**不同家族（异构）**的模型，并将 `temperature = 0.0` 以保证复现性。

use std::sync::Arc;

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use translate::llm_client::{LlmClient, LlmMessage, LlmRequest};

use crate::align::AlignedUnit;
use crate::metrics::GlossaryPair;

pub const DEFAULT_JUDGE_VERSION: &str = "mqm_lit_v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MqmDimension {
    Accuracy,
    Voice,
    Style,
    Terminology,
    Format,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MqmSeverity {
    Critical,
    Major,
    Minor,
}

impl MqmSeverity {
    pub fn penalty(self) -> f64 {
        match self {
            MqmSeverity::Critical => 10.0,
            MqmSeverity::Major => 5.0,
            MqmSeverity::Minor => 1.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MqmError {
    pub dimension: MqmDimension,
    pub severity: MqmSeverity,
    /// 原文或参照中的关键片段
    pub source_quote: String,
    /// 待测译文中的对应问题片段
    pub candidate_quote: String,
    /// 问题简述（中文）
    pub reason: String,
    /// 建议改法（中文）
    #[serde(default)]
    pub suggestion: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct MqmJudgeOutput {
    #[serde(default)]
    errors: Vec<MqmError>,
    #[serde(default)]
    brief_comment: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitJudgeResult {
    pub source_chars: usize,
    pub mqm_score: f64,
    pub penalty_total: f64,
    pub errors: Vec<MqmError>,
    pub brief_comment: String,
    pub pairwise: Option<PairwiseUnitOutcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairwiseWinner {
    Candidate,
    Baseline,
    Tie,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairwiseUnitOutcome {
    pub winner: PairwiseWinner,
    /// 正向 (Candidate=A, Baseline=B) 的原始判定
    pub forward_pick: String,
    /// 反向 (Baseline=A, Candidate=B) 的原始判定
    pub reverse_pick: String,
    pub rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct PairwiseJudgeOutput {
    /// "A" | "B" | "tie"
    winner: String,
    rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DimensionScores {
    pub accuracy: f64,
    pub voice: f64,
    pub style: f64,
    pub terminology: f64,
    pub format: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PairwiseSummary {
    pub baseline_tag: String,
    pub total_units: usize,
    pub wins: usize,
    pub ties: usize,
    pub losses: usize,
    /// (wins + 0.5 * ties) / total_units * 100
    pub effective_win_rate: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JudgeSummary {
    pub judge_version: String,
    pub judge_provider: String,
    pub judge_model: String,
    pub evaluated_units: usize,
    pub total_source_chars: usize,
    /// 每千字归一化 MQM 总分（0..100，越高越接近人工译审标准）
    pub mqm_total: f64,
    pub by_dimension: DimensionScores,
    pub critical_count: usize,
    pub major_count: usize,
    pub minor_count: usize,
    pub pairwise: Option<PairwiseSummary>,
}

pub struct JudgeEngine {
    llm: Arc<LlmClient>,
    provider_name: String,
    model_name: String,
    judge_version: String,
    temperature: f32,
    mqm_schema: serde_json::Value,
    pairwise_schema: serde_json::Value,
}

impl JudgeEngine {
    pub fn new(
        llm: Arc<LlmClient>,
        provider_name: String,
        model_name: String,
        judge_version: String,
        temperature: f32,
    ) -> Self {
        let mqm_schema = serde_json::to_value(schemars::schema_for!(MqmJudgeOutput))
            .expect("MqmJudgeOutput schema");
        let pairwise_schema = serde_json::to_value(schemars::schema_for!(PairwiseJudgeOutput))
            .expect("PairwiseJudgeOutput schema");
        Self {
            llm,
            provider_name,
            model_name,
            judge_version,
            temperature,
            mqm_schema,
            pairwise_schema,
        }
    }

    pub async fn evaluate_unit(
        &self,
        unit: &AlignedUnit,
        glossary: &[GlossaryPair],
        run_pairwise: bool,
    ) -> Result<UnitJudgeResult> {
        let mqm_out = self.score_mqm(unit, glossary).await?;
        let src_chars = unit.source_text.chars().count().max(1);
        let penalty_total: f64 = mqm_out.errors.iter().map(|e| e.severity.penalty()).sum();
        let mqm_score = compute_mqm_score(penalty_total, src_chars);

        let pairwise = if run_pairwise {
            if let Some(ref base) = unit.baseline_text {
                if !base.trim().is_empty() && !unit.translation_text.trim().is_empty() {
                    Some(self.compare_pairwise_swapped(unit, base).await?)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        Ok(UnitJudgeResult {
            source_chars: src_chars,
            mqm_score,
            penalty_total,
            errors: mqm_out.errors,
            brief_comment: mqm_out.brief_comment,
            pairwise,
        })
    }

    pub fn aggregate(
        &self,
        unit_results: &[UnitJudgeResult],
        baseline_tag: Option<&str>,
    ) -> JudgeSummary {
        let total_chars: usize = unit_results.iter().map(|r| r.source_chars).sum();
        let mut total_pen = 0.0;
        let (mut acc_p, mut voice_p, mut style_p, mut term_p, mut fmt_p) = (0.0, 0.0, 0.0, 0.0, 0.0);
        let (mut crit, mut maj, mut min) = (0usize, 0usize, 0usize);

        let mut pw_wins = 0usize;
        let mut pw_ties = 0usize;
        let mut pw_losses = 0usize;

        for r in unit_results {
            for e in &r.errors {
                let p = e.severity.penalty();
                total_pen += p;
                match e.severity {
                    MqmSeverity::Critical => crit += 1,
                    MqmSeverity::Major => maj += 1,
                    MqmSeverity::Minor => min += 1,
                }
                match e.dimension {
                    MqmDimension::Accuracy => acc_p += p,
                    MqmDimension::Voice => voice_p += p,
                    MqmDimension::Style => style_p += p,
                    MqmDimension::Terminology => term_p += p,
                    MqmDimension::Format => fmt_p += p,
                }
            }
            if let Some(pw) = &r.pairwise {
                match pw.winner {
                    PairwiseWinner::Candidate => pw_wins += 1,
                    PairwiseWinner::Tie => pw_ties += 1,
                    PairwiseWinner::Baseline => pw_losses += 1,
                }
            }
        }

        let pw_total = pw_wins + pw_ties + pw_losses;
        let pairwise = if pw_total > 0 {
            Some(PairwiseSummary {
                baseline_tag: baseline_tag.unwrap_or("baseline").to_string(),
                total_units: pw_total,
                wins: pw_wins,
                ties: pw_ties,
                losses: pw_losses,
                effective_win_rate: ((pw_wins as f64 + 0.5 * pw_ties as f64) / pw_total as f64)
                    * 100.0,
            })
        } else {
            None
        };

        JudgeSummary {
            judge_version: self.judge_version.clone(),
            judge_provider: self.provider_name.clone(),
            judge_model: self.model_name.clone(),
            evaluated_units: unit_results.len(),
            total_source_chars: total_chars,
            mqm_total: compute_mqm_score(total_pen, total_chars.max(1)),
            by_dimension: DimensionScores {
                accuracy: compute_mqm_score(acc_p, total_chars.max(1)),
                voice: compute_mqm_score(voice_p, total_chars.max(1)),
                style: compute_mqm_score(style_p, total_chars.max(1)),
                terminology: compute_mqm_score(term_p, total_chars.max(1)),
                format: compute_mqm_score(fmt_p, total_chars.max(1)),
            },
            critical_count: crit,
            major_count: maj,
            minor_count: min,
            pairwise,
        }
    }

    async fn score_mqm(
        &self,
        unit: &AlignedUnit,
        glossary: &[GlossaryPair],
    ) -> Result<MqmJudgeOutput> {
        let system = r#"你是一名资深中日文学/轻小说出版级审校专家，正在执行 Reference-Guided MQM（精细错误标注）评测。
你将收到【日文原文】、【人工参照译文（可选）】和【待测译文】。你的任务是客观、克制地找出【待测译文】中的真实问题，输出严格 JSON。

# 极其重要的校准规则
1. 地域用词豁免：【人工参照译文】可能是台湾繁体译本转简体（例如「起司」「国中」「藉口」「著」「喔」），而【待测译文】的目标是大陆简体中文（「芝士」「初中」「借口」「着」「哦」）。严禁因地域惯用词差异或合理的一义多译扣分！参照译文仅用于核对语义、主语指代与人物语域。
2. 禁止吹毛求疵：若待测译文准确、流畅、贴合人物口吻，可以返回空 `errors: []`，不要硬凑错误。
3. 评测 5 个固定维度（dimension）：
   - `accuracy`：误译、主语/施事搞错（如把被家人问翻成被同学问）、漏译、无中生有。
   - `voice`：人物口吻与语域跑偏（例如文静克制的高中生出现粗鲁/网文/强北方方言腔“啥/瞅见/干嘛”）、敬称失真。
   - `style`：明显翻译腔、日语长定语死译、节奏生硬。
   - `terminology`：专名/人名/店名译法违和（如生硬直译破坏氛围）或段内前后称谓不统一、残留未译假名/罗马音敬称。
   - `format`：对话符号「」混乱、无故劈断段落、残留 `#1` 等标记。
4. 严重度（severity）三档：
   - `critical`（-10）：反转原意、严重事实错误、大段漏译。
   - `major`（-5）：明显误译、主语错位、人物口吻明显崩坏、重要专名译法严重破坏体验。
   - `minor`（-1）：轻微翻译腔、个别用词偏硬或偏口语、小标点/格式瑕疵。

只输出合法 JSON 对象，格式：
{"errors":[{"dimension":"accuracy|voice|style|terminology|format","severity":"critical|major|minor","source_quote":"...","candidate_quote":"...","reason":"...","suggestion":"..."}],"brief_comment":"一句话总评"}"#;

        let term_hint: String = glossary
            .iter()
            .filter_map(|g| Some(format!("{} → {}", g.source_term.as_deref()?, g.target_term.as_deref()?)))
            .take(30)
            .collect::<Vec<_>>()
            .join("\n");

        let mut user = format!("## 【日文原文】\n{}\n", unit.source_text);
        if let Some(ref ref_txt) = unit.reference_text {
            if !ref_txt.trim().is_empty() {
                user.push_str(&format!("\n## 【人工参照译文（仅作语义与语域基准，忽略台/陆用词差异）】\n{}\n", ref_txt));
            }
        }
        if !term_hint.is_empty() {
            user.push_str(&format!("\n## 【流水线自建术语表（供核对一致性）】\n{}\n", term_hint));
        }
        user.push_str(&format!("\n## 【待测译文】\n{}\n", unit.translation_text));

        let overlay = serde_json::json!({ "temperature": self.temperature });
        self.call_json_with_retry(system, &user, &self.mqm_schema, &overlay)
            .await
    }

    async fn compare_pairwise_swapped(
        &self,
        unit: &AlignedUnit,
        baseline: &str,
    ) -> Result<PairwiseUnitOutcome> {
        // Pass 1: A = Candidate, B = Baseline
        let fwd = self
            .compare_once(unit, &unit.translation_text, baseline)
            .await?;
        // Pass 2: A = Baseline, B = Candidate（位置互换消除位置偏置）
        let rev = self
            .compare_once(unit, baseline, &unit.translation_text)
            .await?;

        let fwd_norm = fwd.winner.trim().to_uppercase();
        let rev_norm = rev.winner.trim().to_uppercase();

        let winner = match (fwd_norm.as_str(), rev_norm.as_str()) {
            ("A", "B") => PairwiseWinner::Candidate,
            ("B", "A") => PairwiseWinner::Baseline,
            _ => PairwiseWinner::Tie,
        };

        Ok(PairwiseUnitOutcome {
            winner,
            forward_pick: fwd.winner,
            reverse_pick: rev.winner,
            rationale: format!("正向: {} ｜ 反向: {}", fwd.rationale, rev.rationale),
        })
    }

    async fn compare_once(
        &self,
        unit: &AlignedUnit,
        cand_a: &str,
        cand_b: &str,
    ) -> Result<PairwiseJudgeOutput> {
        let system = r#"你是一名资深中日文学翻译盲测评委。
你将看到【日文原文】、【人工参照译文（可选）】以及两份匿名候选译文【译文 A】和【译文 B】。
判断哪一份在「语义准确度 + 人物口吻/语域还原 + 文学流畅度 + 专名自然一致」综合维度上更接近出版级中文译本。
注意：忽略台版/大陆地域惯用词差异，不要因篇幅更长而偏袒某一方。
只输出严格 JSON：{"winner":"A|B|tie","rationale":"一句话理由"}"#;

        let mut user = format!("## 【日文原文】\n{}\n", unit.source_text);
        if let Some(ref ref_txt) = unit.reference_text {
            if !ref_txt.trim().is_empty() {
                user.push_str(&format!("\n## 【人工参照译文】\n{}\n", ref_txt));
            }
        }
        user.push_str(&format!("\n## 【译文 A】\n{}\n\n## 【译文 B】\n{}\n", cand_a, cand_b));

        let overlay = serde_json::json!({ "temperature": self.temperature });
        self.call_json_with_retry(system, &user, &self.pairwise_schema, &overlay)
            .await
    }

    async fn call_json_with_retry<T: serde::de::DeserializeOwned>(
        &self,
        system: &str,
        user: &str,
        schema: &serde_json::Value,
        overlay: &serde_json::Value,
    ) -> Result<T> {
        let mut history = vec![LlmMessage::user(user.to_string())];
        let base_len = history.len();
        let mut last_err = String::new();

        for attempt in 0..3 {
            let raw = self
                .llm
                .complete(LlmRequest {
                    history: &mut history,
                    system,
                    fallback_system: Some(system),
                    schema: Some(schema),
                    extra_param_overlay: Some(overlay),
                })
                .await?;

            match parse_lenient_json::<T>(&raw) {
                Ok(parsed) => return Ok(parsed),
                Err(e) => {
                    last_err = e.to_string();
                    tracing::warn!(attempt, error = %last_err, "judge JSON parse failed, retrying");
                    history.truncate(base_len);
                    history.push(LlmMessage::assistant(raw));
                    history.push(LlmMessage::user(format!(
                        "Your response was not valid JSON ({last_err}). Output ONLY a single valid JSON object with no markdown fences."
                    )));
                }
            }
        }

        anyhow::bail!("judge JSON parse failed after 3 attempts: {last_err}")
    }
}

/// 标准每千字归一化 MQM 得分（0..100）。
pub fn compute_mqm_score(total_penalty: f64, source_chars: usize) -> f64 {
    if source_chars == 0 {
        return 0.0;
    }
    let per_1k = total_penalty / (source_chars as f64 / 1000.0);
    (100.0 - per_1k).clamp(0.0, 100.0)
}

fn parse_lenient_json<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    if let Ok(v) = serde_json::from_str::<T>(stripped) {
        return Ok(v);
    }
    // 容错：找第一个 `{` 起用 streaming deserializer 取首个完整 JSON 对象
    let start = stripped.find('{').unwrap_or(0);
    let mut iter = serde_json::Deserializer::from_str(&stripped[start..])
        .into_iter::<serde_json::Value>();
    if let Some(Ok(val)) = iter.next() {
        return Ok(serde_json::from_value::<T>(val)?);
    }
    anyhow::bail!("invalid JSON response")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mqm_score_normalizes_per_1000_chars() {
        // 2000 字原文，扣 10 分（2 个 Major）→ 每千字扣 5 分 → 95.0
        assert!((compute_mqm_score(10.0, 2000) - 95.0).abs() < 1e-6);
        // 0 扣分 → 100.0
        assert!((compute_mqm_score(0.0, 1500) - 100.0).abs() < 1e-6);
        // 扣分爆表 → 钳制到 0.0
        assert!((compute_mqm_score(500.0, 1000) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn parses_fenced_and_trailing_json() {
        let raw = "```json\n{\"errors\":[{\"dimension\":\"voice\",\"severity\":\"major\",\"source_quote\":\"なんだい\",\"candidate_quote\":\"干嘛\",\"reason\":\"口吻偏粗鲁\",\"suggestion\":\"什么事\"}],\"brief_comment\":\"口吻略粗\"}\n```\nextra text";
        let out: MqmJudgeOutput = parse_lenient_json(raw).expect("lenient parse");
        assert_eq!(out.errors.len(), 1);
        assert_eq!(out.errors[0].dimension, MqmDimension::Voice);
        assert_eq!(out.errors[0].severity, MqmSeverity::Major);
    }
}
