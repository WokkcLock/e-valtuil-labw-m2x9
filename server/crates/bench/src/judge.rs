//! 三层量化裁判引擎（第 2 层 Reference-Guided MQM + 第 3 层 Pairwise 位置交换盲测）。
//!
//! 100% 复用 `translate::llm_client::LlmClient`（自带流式防乱码、限流、重试、json_schema strict）。
//! 建议使用与翻译模型**不同家族（异构）**的模型，并将 `temperature = 0.0` 以保证复现性。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use translate::llm_client::{LlmClient, LlmMessage, LlmRequest};

use crate::align::AlignedUnit;
use crate::case::GoldenTerm;
use crate::metrics::is_japanese_source;

pub const DEFAULT_JUDGE_VERSION: &str = "mqm_lit_v2";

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
    #[serde(default)]
    pub pairwise: Option<PairwiseUnitOutcome>,
    #[serde(default)]
    pub pairwise_vs_ref: Option<PairwiseUnitOutcome>,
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
    /// 正向 (Candidate=A, Baseline/Reference=B) 的原始判定
    pub forward_pick: String,
    /// 反向 (Baseline/Reference=A, Candidate=B) 的原始判定
    pub reverse_pick: String,
    pub rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct PairwiseJudgeOutput {
    /// 先客观简评译文 A 的 1~2 句优缺点（推理先行，消除直觉偏置）
    #[serde(default)]
    analysis_a: String,
    /// 先客观简评译文 B 的 1~2 句优缺点（推理先行，消除直觉偏置）
    #[serde(default)]
    analysis_b: String,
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
    /// 每千字原文累计扣分（total_penalty / (total_source_chars / 1000.0)）
    #[serde(default)]
    pub penalty_per_1k: f64,
    pub by_dimension: DimensionScores,
    pub critical_count: usize,
    pub major_count: usize,
    pub minor_count: usize,
    #[serde(default)]
    pub pairwise: Option<PairwiseSummary>,
    #[serde(default)]
    pub pairwise_vs_ref: Option<PairwiseSummary>,
}

impl JudgeSummary {
    pub fn aggregate(
        judge_version: impl Into<String>,
        judge_provider: impl Into<String>,
        judge_model: impl Into<String>,
        unit_results: &[UnitJudgeResult],
        baseline_tag: Option<&str>,
    ) -> Self {
        let total_chars: usize = unit_results.iter().map(|r| r.source_chars).sum();
        let mut total_pen = 0.0;
        let (mut acc_p, mut voice_p, mut style_p, mut term_p, mut fmt_p) = (0.0, 0.0, 0.0, 0.0, 0.0);
        let (mut crit, mut maj, mut min) = (0usize, 0usize, 0usize);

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
        }

        let pairwise = aggregate_pairwise(
            unit_results
                .iter()
                .filter_map(|r| r.pairwise.as_ref().map(|p| p.winner)),
            baseline_tag.unwrap_or("baseline").to_string(),
        );
        let pairwise_vs_ref = aggregate_pairwise(
            unit_results
                .iter()
                .filter_map(|r| r.pairwise_vs_ref.as_ref().map(|p| p.winner)),
            "reference".to_string(),
        );

        Self {
            judge_version: judge_version.into(),
            judge_provider: judge_provider.into(),
            judge_model: judge_model.into(),
            evaluated_units: unit_results.len(),
            total_source_chars: total_chars,
            mqm_total: compute_mqm_score(total_pen, total_chars),
            penalty_per_1k: compute_penalty_per_1k(total_pen, total_chars),
            by_dimension: DimensionScores {
                accuracy: compute_mqm_score(acc_p, total_chars),
                voice: compute_mqm_score(voice_p, total_chars),
                style: compute_mqm_score(style_p, total_chars),
                terminology: compute_mqm_score(term_p, total_chars),
                format: compute_mqm_score(fmt_p, total_chars),
            },
            critical_count: crit,
            major_count: maj,
            minor_count: min,
            pairwise,
            pairwise_vs_ref,
        }
    }
}

fn aggregate_pairwise(
    winners: impl Iterator<Item = PairwiseWinner>,
    baseline_tag: String,
) -> Option<PairwiseSummary> {
    let mut wins = 0usize;
    let mut ties = 0usize;
    let mut losses = 0usize;
    for winner in winners {
        match winner {
            PairwiseWinner::Candidate => wins += 1,
            PairwiseWinner::Tie => ties += 1,
            PairwiseWinner::Baseline => losses += 1,
        }
    }
    let total_units = wins + ties + losses;
    if total_units == 0 {
        return None;
    }
    Some(PairwiseSummary {
        baseline_tag,
        total_units,
        wins,
        ties,
        losses,
        effective_win_rate: ((wins as f64 + 0.5 * ties as f64) / total_units as f64) * 100.0,
    })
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
        let mqm_schema = build_strict_schema::<MqmJudgeOutput>("MqmJudgeOutput");
        let pairwise_schema = build_strict_schema::<PairwiseJudgeOutput>("PairwiseJudgeOutput");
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

    pub fn judge_version(&self) -> &str {
        &self.judge_version
    }

    pub fn provider(&self) -> &str {
        &self.provider_name
    }

    pub fn model(&self) -> &str {
        &self.model_name
    }

    pub fn temperature(&self) -> f32 {
        self.temperature
    }

    pub async fn evaluate_unit(
        &self,
        unit: &AlignedUnit,
        source_language: &str,
        golden_terms: &[GoldenTerm],
        run_pairwise_base: bool,
        run_pairwise_ref: bool,
    ) -> Result<UnitJudgeResult> {
        let mqm_out = self.score_mqm(unit, source_language, golden_terms).await?;
        let src_chars = unit.source_text.chars().count().max(1);
        let penalty_total: f64 = mqm_out.errors.iter().map(|e| e.severity.penalty()).sum();
        let mqm_score = compute_mqm_score(penalty_total, src_chars);

        let cand_non_empty = !unit.translation_text.trim().is_empty();

        let pairwise = if run_pairwise_base && cand_non_empty {
            if let Some(ref base) = unit.baseline_text {
                if !base.trim().is_empty() {
                    Some(
                        self.compare_pairwise_swapped(unit, source_language, base, true)
                            .await?,
                    )
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let pairwise_vs_ref = if run_pairwise_ref && cand_non_empty {
            if let Some(ref ref_txt) = unit.reference_text {
                if !ref_txt.trim().is_empty() {
                    // 关键公平规则：与人工参照译文盲测时禁止附带【人工参照译文】段，防止剧透答案
                    Some(
                        self.compare_pairwise_swapped(unit, source_language, ref_txt, false)
                            .await?,
                    )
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
            pairwise_vs_ref,
        })
    }

    pub fn aggregate(
        &self,
        unit_results: &[UnitJudgeResult],
        baseline_tag: Option<&str>,
    ) -> JudgeSummary {
        JudgeSummary::aggregate(
            self.judge_version.clone(),
            self.provider_name.clone(),
            self.model_name.clone(),
            unit_results,
            baseline_tag,
        )
    }

    async fn score_mqm(
        &self,
        unit: &AlignedUnit,
        source_language: &str,
        golden_terms: &[GoldenTerm],
    ) -> Result<MqmJudgeOutput> {
        let system = build_mqm_system_prompt(source_language);
        let user = build_mqm_user_prompt(unit, source_language, golden_terms);

        let overlay = serde_json::json!({ "temperature": self.temperature });
        self.call_json_with_retry(&system, &user, &self.mqm_schema, &overlay)
            .await
    }

    async fn compare_pairwise_swapped(
        &self,
        unit: &AlignedUnit,
        source_language: &str,
        opponent: &str,
        include_reference: bool,
    ) -> Result<PairwiseUnitOutcome> {
        // Pass 1: A = Candidate, B = Opponent
        let fwd = self
            .compare_once(
                unit,
                source_language,
                &unit.translation_text,
                opponent,
                include_reference,
            )
            .await?;
        // Pass 2: A = Opponent, B = Candidate（位置互换消除位置偏置）
        let rev = self
            .compare_once(
                unit,
                source_language,
                opponent,
                &unit.translation_text,
                include_reference,
            )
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
        source_language: &str,
        cand_a: &str,
        cand_b: &str,
        include_reference: bool,
    ) -> Result<PairwiseJudgeOutput> {
        let system = build_pairwise_system_prompt(source_language, include_reference);
        let user =
            build_pairwise_user_prompt(unit, source_language, cand_a, cand_b, include_reference);

        let overlay = serde_json::json!({ "temperature": self.temperature });
        self.call_json_with_retry(&system, &user, &self.pairwise_schema, &overlay)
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
                    cancel: None,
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

enum SourceLangKind<'a> {
    Japanese,
    English,
    Other(&'a str),
}

fn classify_source_language(source_language: &str) -> SourceLangKind<'_> {
    if is_japanese_source(source_language) {
        return SourceLangKind::Japanese;
    }
    let trimmed = source_language.trim();
    let norm = trimmed.to_ascii_lowercase();
    if matches!(norm.as_str(), "en" | "eng" | "english")
        || norm.starts_with("en-")
        || norm.starts_with("en_")
    {
        return SourceLangKind::English;
    }
    SourceLangKind::Other(if trimmed.is_empty() { "原语" } else { trimmed })
}

fn source_text_label(source_language: &str) -> String {
    match classify_source_language(source_language) {
        SourceLangKind::Japanese => "【日文原文】".to_string(),
        SourceLangKind::English => "【英文原文】".to_string(),
        SourceLangKind::Other(lang) => format!("【原文（{lang}）】"),
    }
}

pub fn build_mqm_system_prompt(source_language: &str) -> String {
    let src_label = source_text_label(source_language);
    let style_common = "明显翻译腔（僵硬的“的”字堆砌、机械“进行/做出/显得”、过多不自然的主语代词“他/她/它”重复）";
    let roughness_rule = "同时必须保留原文有意为之的功能性粗糙感与口语停顿，不要把符合角色设定的不完美表达误判为语病。";

    match classify_source_language(source_language) {
        SourceLangKind::Japanese => format!(
            r#"你是一名资深中日文学/轻小说出版级审校专家，正在执行 Reference-Guided MQM（精细错误标注）评测。
你将收到{src_label}、【人工参照译文（可选）】、【关键专名表（可选）】和【待测译文】。你的任务是客观、克制地找出【待测译文】中的真实问题，输出严格 JSON。

# 极其重要的校准规则
1. 台/陆合理用词豁免：【人工参照译文】可能是台湾繁体译本转简体（例如「起司」「国中」「藉口」「著」「喔」），而【待测译文】的目标是大陆简体中文（「芝士」「初中」「借口」「着」「哦」）。严禁因地域惯用词差异或合理的一义多译扣分！参照译文仅用于核对语义、省略主语指代与人物语域。
2. 禁止吹毛求疵：若待测译文准确、流畅、贴合人物口吻，可以返回空 `errors: []`，不要硬凑错误。
3. 评测 5 个固定维度（dimension）：
   - `accuracy`：误译、省略主语/施事搞错（如把被家人问翻成被同学问）、漏译、无中生有。
   - `voice`：人物口吻与人物语域跑偏（例如文静克制的高中生出现粗鲁/网文/强北方方言腔“啥/瞅见/干嘛”）、敬称还原失真。
   - `style`：{style_common}、日语长定语死译、节奏生硬；{roughness_rule}
   - `terminology`：专名/人名/店名译法违和、偏离关键专名表可接受译法、段内前后称谓不统一、残留未译假名/罗马音敬称。
   - `format`：对话符号「」与成对标点混乱、无故劈断段落、残留 `#1` 等标记。
4. 严重度（severity）三档：
   - `critical`（-10）：反转原意、严重事实错误、大段漏译。
   - `major`（-5）：明显误译、省略主语错位、人物口吻明显崩坏、重要专名译法严重破坏体验。
   - `minor`（-1）：轻微翻译腔、个别用词偏硬或偏口语、小标点/格式瑕疵。

只输出合法 JSON 对象，格式：
{{"errors":[{{"dimension":"accuracy|voice|style|terminology|format","severity":"critical|major|minor","source_quote":"...","candidate_quote":"...","reason":"...","suggestion":"..."}}],"brief_comment":"一句话总评"}}"#
        ),
        SourceLangKind::English => format!(
            r#"你是一名资深英中文学出版级审校专家，正在执行 Reference-Guided MQM（精细错误标注）评测。
你将收到{src_label}、【人工参照译文（可选）】、【关键专名表（可选）】和【待测译文】。你的任务是客观、克制地找出【待测译文】中的真实问题，输出严格 JSON。

# 极其重要的校准规则
1. 合理归化与用词豁免：【人工参照译文】仅用于核对语义、代词指代与叙事基调；严禁因不同译本间的合理用词差异或一义多译扣分。重点核查斜体心理描写/重音还原、英文长从句自然断句、文化习语归化与避免直译介词结构。
2. 禁止吹毛求疵：若待测译文准确、流畅、贴合人物口吻，可以返回空 `errors: []`，不要硬凑错误。
3. 评测 5 个固定维度（dimension）：
   - `accuracy`：误译、主语/指代搞错、漏译、无中生有、文化习语归化失当导致偏离原意。
   - `voice`：人物口吻与叙事语域跑偏、斜体心理描写/重音还原缺失或过度夸张。
   - `style`：{style_common}、英文长从句自然断句失败、直译介词结构导致节奏生硬；{roughness_rule}
   - `terminology`：专名/人名/地名译法违和、偏离关键专名表可接受译法或段内前后称谓不统一。
   - `format`：对话引号与成对标点混乱、无故劈断段落、残留 `#1` 等标记。
4. 严重度（severity）三档：
   - `critical`（-10）：反转原意、严重事实错误、大段漏译。
   - `major`（-5）：明显误译、指代错位、人物语域明显崩坏、重要专名译法严重破坏体验。
   - `minor`（-1）：轻微翻译腔、个别用词偏硬、小标点/格式瑕疵。

只输出合法 JSON 对象，格式：
{{"errors":[{{"dimension":"accuracy|voice|style|terminology|format","severity":"critical|major|minor","source_quote":"...","candidate_quote":"...","reason":"...","suggestion":"..."}}],"brief_comment":"一句话总评"}}"#
        ),
        SourceLangKind::Other(_) => format!(
            r#"你是一名资深文学翻译出版级审校专家，正在执行 Reference-Guided MQM（精细错误标注）评测。
你将收到{src_label}、【人工参照译文（可选）】、【关键专名表（可选）】和【待测译文】。你的任务是客观、克制地找出【待测译文】中的真实问题，输出严格 JSON。

# 极其重要的校准规则
1. 合理表达豁免：【人工参照译文】仅用于核对语义、主语指代与叙事语域；严禁因不同译本间的合理用词差异或一义多译扣分。
2. 禁止吹毛求疵：若待测译文准确、流畅、贴合人物口吻，可以返回空 `errors: []`，不要硬凑错误。
3. 评测 5 个固定维度（dimension）：
   - `accuracy`：误译、主语/指代搞错、漏译、无中生有。
   - `voice`：人物口吻与叙事语域跑偏、称谓与语气失真。
   - `style`：{style_common}、长句切分生硬、行文节奏失衡；{roughness_rule}
   - `terminology`：专名/人名/地名译法违和、偏离关键专名表可接受译法或段内前后称谓不统一。
   - `format`：对话引号与成对标点混乱、无故劈断段落、残留 `#1` 等标记。
4. 严重度（severity）三档：
   - `critical`（-10）：反转原意、严重事实错误、大段漏译。
   - `major`（-5）：明显误译、主语/指代错位、人物口吻明显崩坏、重要专名译法严重破坏体验。
   - `minor`（-1）：轻微翻译腔、个别用词偏硬、小标点/格式瑕疵。

只输出合法 JSON 对象，格式：
{{"errors":[{{"dimension":"accuracy|voice|style|terminology|format","severity":"critical|major|minor","source_quote":"...","candidate_quote":"...","reason":"...","suggestion":"..."}}],"brief_comment":"一句话总评"}}"#
        ),
    }
}

fn format_golden_terms(golden_terms: &[GoldenTerm]) -> String {
    golden_terms
        .iter()
        .filter_map(|t| {
            let src = t.source.trim();
            if src.is_empty() {
                return None;
            }
            let targets: Vec<&str> = t
                .acceptable_targets
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            let note = t.note.trim();
            if targets.is_empty() && note.is_empty() {
                return None;
            }
            let mut line = if targets.is_empty() {
                src.to_string()
            } else {
                format!("{src} -> {}", targets.join(" / "))
            };
            if !note.is_empty() {
                line.push_str(&format!("（{note}）"));
            }
            Some(line)
        })
        .take(40)
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn build_mqm_user_prompt(
    unit: &AlignedUnit,
    source_language: &str,
    golden_terms: &[GoldenTerm],
) -> String {
    let src_label = source_text_label(source_language);
    let term_hint = format_golden_terms(golden_terms);

    let mut user = format!("## {src_label}\n{}\n", unit.source_text);
    if let Some(ref ref_txt) = unit.reference_text
        && !ref_txt.trim().is_empty()
    {
        let ref_header = if is_japanese_source(source_language) {
            "【人工参照译文（仅作语义与语域基准，忽略台/陆用词差异）】"
        } else {
            "【人工参照译文（仅作语义与语域基准，忽略合理一义多译差异）】"
        };
        user.push_str(&format!("\n## {ref_header}\n{ref_txt}\n"));
    }
    if !term_hint.is_empty() {
        user.push_str(&format!(
            "\n## 【中立关键专名表（可接受译法）】\n{term_hint}\n"
        ));
    }
    user.push_str(&format!("\n## 【待测译文】\n{}\n", unit.translation_text));
    user
}

pub fn build_pairwise_system_prompt(source_language: &str, include_reference: bool) -> String {
    let src_label = source_text_label(source_language);
    let (role, lang_note) = match classify_source_language(source_language) {
        SourceLangKind::Japanese => (
            "你是一名资深中日文学翻译盲测评委。",
            "忽略台版/大陆地域惯用词差异，关注敬称还原、省略主语指代与人物语域；保留原文有意为之的功能性粗糙感与口语停顿，不要因篇幅更长而偏袒某一方。",
        ),
        SourceLangKind::English => (
            "你是一名资深英中文学翻译盲测评委。",
            "关注斜体心理描写/重音还原、英文长从句自然断句、文化习语归化与避免直译介词结构；忽略合理一义多译差异，保留原文有意为之的功能性粗糙感与口语停顿，不要因篇幅更长而偏袒某一方。",
        ),
        SourceLangKind::Other(_) => (
            "你是一名资深文学翻译盲测评委。",
            "忽略合理一义多译差异，保留原文有意为之的功能性粗糙感与口语停顿，不要因篇幅更长而偏袒某一方。",
        ),
    };
    let input_desc = if include_reference {
        format!(
            "你将看到{src_label}、【人工参照译文（可选）】以及两份匿名候选译文【译文 A】和【译文 B】。"
        )
    } else {
        format!("你将看到{src_label}以及两份匿名候选译文【译文 A】和【译文 B】。")
    };

    format!(
        r#"{role}
{input_desc}
判断哪一份在「语义准确度 + 人物口吻/语域还原 + 文学流畅度与反翻译腔 + 专名自然一致」综合维度上更接近出版级中文译本。
注意：{lang_note}
请务必先推理、后裁决：先分别用 1~2 句简洁客观地分析【译文 A】与【译文 B】的优缺点（写入 `analysis_a` 和 `analysis_b`），再决定胜者（`winner`：`"A"` / `"B"` / `"tie"`）并给出一句话总结（`rationale`）。
只输出严格 JSON：{{"analysis_a":"对译文A的1~2句客观简评","analysis_b":"对译文B的1~2句客观简评","winner":"A|B|tie","rationale":"一句话理由"}}"#
    )
}

pub fn build_pairwise_user_prompt(
    unit: &AlignedUnit,
    source_language: &str,
    cand_a: &str,
    cand_b: &str,
    include_reference: bool,
) -> String {
    let src_label = source_text_label(source_language);
    let mut user = format!("## {src_label}\n{}\n", unit.source_text);
    if include_reference
        && let Some(ref ref_txt) = unit.reference_text
        && !ref_txt.trim().is_empty()
    {
        user.push_str(&format!("\n## 【人工参照译文】\n{ref_txt}\n"));
    }
    user.push_str(&format!(
        "\n## 【译文 A】\n{cand_a}\n\n## 【译文 B】\n{cand_b}\n"
    ));
    user
}

/// 构建 OpenAI `json_schema` strict 模式兼容的 Schema（同时保留 Rust 侧 `#[serde(default)]` 容错反序列化）。
fn build_strict_schema<T: JsonSchema>(schema_name: &str) -> serde_json::Value {
    let mut schema = match serde_json::to_value(schemars::schema_for!(T)) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(error = %e, schema = schema_name, "failed to serialize JSON schema");
            return serde_json::json!({});
        }
    };
    normalize_strict_json_schema(&mut schema);
    schema
}

fn normalize_strict_json_schema(schema: &mut serde_json::Value) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };

    obj.remove("default");

    let is_object_schema = obj.contains_key("properties")
        || matches!(
            obj.get("type"),
            Some(serde_json::Value::String(t)) if t == "object"
        )
        || matches!(
            obj.get("type"),
            Some(serde_json::Value::Array(arr))
                if arr.iter().any(|v| v.as_str() == Some("object"))
        );

    if is_object_schema {
        obj.insert(
            "additionalProperties".to_string(),
            serde_json::Value::Bool(false),
        );
        if let Some(serde_json::Value::Object(props)) = obj.get("properties") {
            let required: Vec<serde_json::Value> = props
                .keys()
                .map(|k| serde_json::Value::String(k.clone()))
                .collect();
            obj.insert("required".to_string(), serde_json::Value::Array(required));
        }
    }

    for map_key in ["properties", "$defs", "definitions"] {
        if let Some(serde_json::Value::Object(map)) = obj.get_mut(map_key) {
            for val in map.values_mut() {
                normalize_strict_json_schema(val);
            }
        }
    }

    if let Some(items) = obj.get_mut("items") {
        match items {
            serde_json::Value::Array(arr) => {
                for item in arr.iter_mut() {
                    normalize_strict_json_schema(item);
                }
            }
            other => normalize_strict_json_schema(other),
        }
    }

    for arr_key in ["anyOf", "oneOf", "allOf"] {
        if let Some(serde_json::Value::Array(arr)) = obj.get_mut(arr_key) {
            for item in arr.iter_mut() {
                normalize_strict_json_schema(item);
            }
        }
    }
}

/// 单元级持久化裁判缓存（按 SHA-256 键控，写盘采用同目录临时文件 + 原子 `rename`）。
pub struct JudgeCache {
    path: PathBuf,
    entries: BTreeMap<String, UnitJudgeResult>,
}

impl JudgeCache {
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let raw = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Self {
                    path,
                    entries: BTreeMap::new(),
                };
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "failed to read judge cache, starting empty");
                return Self {
                    path,
                    entries: BTreeMap::new(),
                };
            }
        };
        match serde_json::from_str::<BTreeMap<String, UnitJudgeResult>>(&raw) {
            Ok(entries) => Self { path, entries },
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "corrupt judge cache JSON, starting empty");
                Self {
                    path,
                    entries: BTreeMap::new(),
                }
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<UnitJudgeResult> {
        self.entries.get(key).cloned()
    }

    pub fn insert_and_save(&mut self, key: String, value: UnitJudgeResult) -> Result<()> {
        let prev = self.entries.insert(key.clone(), value);
        if let Err(err) = self.persist() {
            match prev {
                Some(old) => {
                    self.entries.insert(key, old);
                }
                None => {
                    self.entries.remove(&key);
                }
            }
            return Err(err);
        }
        Ok(())
    }

    fn persist(&self) -> Result<()> {
        static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let file_name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("judge_cache.json");
        let tmp_name = format!("{file_name}.{pid}.{seq}.tmp");
        let tmp_path = match self.path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create judge cache dir: {}", parent.display())
                })?;
                parent.join(tmp_name)
            }
            _ => PathBuf::from(tmp_name),
        };

        let payload = serde_json::to_string_pretty(&self.entries)
            .context("failed to serialize judge cache entries")?;
        if let Err(e) = std::fs::write(&tmp_path, payload) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e).with_context(|| {
                format!("failed to write temp judge cache: {}", tmp_path.display())
            });
        }
        if let Err(e) = std::fs::rename(&tmp_path, &self.path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e).with_context(|| {
                format!(
                    "failed to atomically replace judge cache: {}",
                    self.path.display()
                )
            });
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct CacheKeyPayload<'a> {
    judge_version: &'a str,
    judge_provider: &'a str,
    judge_model: &'a str,
    temperature_bits: u32,
    source_language: &'a str,
    source_text: &'a str,
    reference_text: Option<&'a str>,
    translation_text: &'a str,
    golden_terms: &'a [GoldenTerm],
    run_pairwise_base: bool,
    baseline_text: Option<&'a str>,
    run_pairwise_ref: bool,
}

fn hash_str(hasher: &mut Sha256, s: &str) {
    hasher.update((s.len() as u64).to_le_bytes());
    hasher.update(s.as_bytes());
}

fn hash_opt_str(hasher: &mut Sha256, s: Option<&str>) {
    match s {
        Some(v) => {
            hasher.update([1u8]);
            hash_str(hasher, v);
        }
        None => hasher.update([0u8]),
    }
}

/// 基于裁判配置、源语种、对齐单元全文与中立考词表计算确定性 SHA-256 缓存键。
#[allow(clippy::too_many_arguments)]
pub fn compute_unit_cache_key(
    judge_version: &str,
    judge_provider: &str,
    judge_model: &str,
    temperature: f32,
    source_language: &str,
    unit: &AlignedUnit,
    golden_terms: &[GoldenTerm],
    run_pairwise_base: bool,
    run_pairwise_ref: bool,
) -> String {
    let temperature_bits = if temperature.is_nan() {
        f32::NAN.to_bits()
    } else if temperature == 0.0 {
        0.0f32.to_bits()
    } else {
        temperature.to_bits()
    };
    let reference_text = unit
        .reference_text
        .as_deref()
        .filter(|s| !s.trim().is_empty());
    let raw_baseline_text = unit
        .baseline_text
        .as_deref()
        .filter(|s| !s.trim().is_empty());
    let effective_run_pairwise_base = run_pairwise_base && raw_baseline_text.is_some();
    let effective_run_pairwise_ref = run_pairwise_ref && reference_text.is_some();
    let baseline_text = if effective_run_pairwise_base {
        raw_baseline_text
    } else {
        None
    };
    let payload = CacheKeyPayload {
        judge_version,
        judge_provider,
        judge_model,
        temperature_bits,
        source_language,
        source_text: &unit.source_text,
        reference_text,
        translation_text: &unit.translation_text,
        golden_terms,
        run_pairwise_base: effective_run_pairwise_base,
        baseline_text,
        run_pairwise_ref: effective_run_pairwise_ref,
    };

    let mut hasher = Sha256::new();
    match serde_json::to_vec(&payload) {
        Ok(bytes) => hasher.update(&bytes),
        Err(e) => {
            tracing::error!(error = %e, "unexpected error serializing judge cache key payload");
            hash_str(&mut hasher, judge_version);
            hash_str(&mut hasher, judge_provider);
            hash_str(&mut hasher, judge_model);
            hasher.update(temperature_bits.to_le_bytes());
            hash_str(&mut hasher, source_language);
            hash_str(&mut hasher, &unit.source_text);
            hash_opt_str(&mut hasher, reference_text);
            hash_str(&mut hasher, &unit.translation_text);
            hasher.update((golden_terms.len() as u64).to_le_bytes());
            for term in golden_terms {
                hash_str(&mut hasher, &term.source);
                hasher.update((term.acceptable_targets.len() as u64).to_le_bytes());
                for target in &term.acceptable_targets {
                    hash_str(&mut hasher, target);
                }
                hash_str(&mut hasher, &term.note);
            }
            hasher.update([u8::from(effective_run_pairwise_base)]);
            hash_opt_str(&mut hasher, baseline_text);
            hasher.update([u8::from(effective_run_pairwise_ref)]);
        }
    }
    hex::encode(hasher.finalize())
}

/// 每千字原文累计扣分（`source_chars == 0` 时返回 `0.0`）。
pub fn compute_penalty_per_1k(total_penalty: f64, source_chars: usize) -> f64 {
    if source_chars == 0 {
        return 0.0;
    }
    (total_penalty * 1000.0) / (source_chars as f64)
}

/// 标准每千字归一化 MQM 得分（0..100）。
pub fn compute_mqm_score(total_penalty: f64, source_chars: usize) -> f64 {
    if source_chars == 0 {
        return 0.0;
    }
    (100.0 - compute_penalty_per_1k(total_penalty, source_chars)).clamp(0.0, 100.0)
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

    #[test]
    fn mqm_system_prompt_adapts_to_japanese_and_english_with_anti_translationese() {
        assert_eq!(DEFAULT_JUDGE_VERSION, "mqm_lit_v2");

        let ja_prompt = build_mqm_system_prompt("Japanese");
        assert!(ja_prompt.contains("【日文原文】"));
        assert!(ja_prompt.contains("敬称"));
        assert!(ja_prompt.contains("省略主语"));
        assert!(ja_prompt.contains("人物语域"));
        assert!(ja_prompt.contains("台/陆"));
        assert!(ja_prompt.contains("“的”字堆砌"));
        assert!(ja_prompt.contains("进行/做出/显得"));
        assert!(ja_prompt.contains("他/她/它"));
        assert!(ja_prompt.contains("功能性粗糙感"));
        assert!(ja_prompt.contains("口语停顿"));

        let en_prompt = build_mqm_system_prompt("en-US");
        assert!(en_prompt.contains("【英文原文】"));
        assert!(en_prompt.contains("斜体心理描写"));
        assert!(en_prompt.contains("英文长从句自然断句"));
        assert!(en_prompt.contains("文化习语归化"));
        assert!(en_prompt.contains("介词结构"));
        assert!(!en_prompt.contains("日文原文"));
        assert!(!en_prompt.contains("中日"));
        assert!(en_prompt.contains("“的”字堆砌"));
        assert!(en_prompt.contains("功能性粗糙感"));

        let fr_prompt = build_mqm_system_prompt("French");
        assert!(fr_prompt.contains("【原文（French）】"));
        assert!(!fr_prompt.contains("日文原文"));
        assert!(!fr_prompt.contains("中日"));
        assert!(fr_prompt.contains("功能性粗糙感"));
    }

    #[test]
    fn judge_summary_computes_penalty_per_1k_and_pairwise_vs_ref() {
        let unit1 = UnitJudgeResult {
            source_chars: 1000,
            mqm_score: 85.0,
            penalty_total: 15.0,
            errors: vec![
                MqmError {
                    dimension: MqmDimension::Accuracy,
                    severity: MqmSeverity::Critical,
                    source_quote: "s1".into(),
                    candidate_quote: "c1".into(),
                    reason: "r1".into(),
                    suggestion: "g1".into(),
                },
                MqmError {
                    dimension: MqmDimension::Voice,
                    severity: MqmSeverity::Major,
                    source_quote: "s2".into(),
                    candidate_quote: "c2".into(),
                    reason: "r2".into(),
                    suggestion: "g2".into(),
                },
            ],
            brief_comment: "u1".into(),
            pairwise: Some(PairwiseUnitOutcome {
                winner: PairwiseWinner::Candidate,
                forward_pick: "A".into(),
                reverse_pick: "B".into(),
                rationale: "cand wins base".into(),
            }),
            pairwise_vs_ref: Some(PairwiseUnitOutcome {
                winner: PairwiseWinner::Baseline,
                forward_pick: "B".into(),
                reverse_pick: "A".into(),
                rationale: "ref wins".into(),
            }),
        };
        let unit2 = UnitJudgeResult {
            source_chars: 1000,
            mqm_score: 99.0,
            penalty_total: 1.0,
            errors: vec![MqmError {
                dimension: MqmDimension::Style,
                severity: MqmSeverity::Minor,
                source_quote: "s3".into(),
                candidate_quote: "c3".into(),
                reason: "r3".into(),
                suggestion: "g3".into(),
            }],
            brief_comment: "u2".into(),
            pairwise: Some(PairwiseUnitOutcome {
                winner: PairwiseWinner::Tie,
                forward_pick: "A".into(),
                reverse_pick: "A".into(),
                rationale: "tie base".into(),
            }),
            pairwise_vs_ref: Some(PairwiseUnitOutcome {
                winner: PairwiseWinner::Tie,
                forward_pick: "tie".into(),
                reverse_pick: "tie".into(),
                rationale: "tie ref".into(),
            }),
        };

        let summary = JudgeSummary::aggregate(
            DEFAULT_JUDGE_VERSION,
            "ark_agent_plan",
            "glm-5.3-flash",
            &[unit1, unit2],
            Some("v1-baseline"),
        );

        assert_eq!(summary.judge_version, "mqm_lit_v2");
        assert_eq!(summary.evaluated_units, 2);
        assert_eq!(summary.total_source_chars, 2000);
        // total penalty = 10 + 5 + 1 = 16 over 2000 chars => penalty_per_1k = 8.0, mqm_total = 92.0
        assert!((summary.penalty_per_1k - 8.0).abs() < 1e-9);
        assert!((summary.mqm_total - 92.0).abs() < 1e-9);
        assert_eq!(summary.critical_count, 1);
        assert_eq!(summary.major_count, 1);
        assert_eq!(summary.minor_count, 1);

        let pw_base = summary.pairwise.as_ref().expect("pairwise vs baseline");
        assert_eq!(pw_base.baseline_tag, "v1-baseline");
        assert_eq!(pw_base.total_units, 2);
        assert_eq!(pw_base.wins, 1);
        assert_eq!(pw_base.ties, 1);
        assert_eq!(pw_base.losses, 0);
        assert!((pw_base.effective_win_rate - 75.0).abs() < 1e-9);

        let pw_ref = summary
            .pairwise_vs_ref
            .as_ref()
            .expect("pairwise vs reference");
        assert_eq!(pw_ref.baseline_tag, "reference");
        assert_eq!(pw_ref.total_units, 2);
        assert_eq!(pw_ref.wins, 0);
        assert_eq!(pw_ref.ties, 1);
        assert_eq!(pw_ref.losses, 1);
        assert!((pw_ref.effective_win_rate - 25.0).abs() < 1e-9);

        let empty = JudgeSummary::aggregate(DEFAULT_JUDGE_VERSION, "p", "m", &[], None);
        assert!((empty.penalty_per_1k - 0.0).abs() < 1e-9);
        assert!(empty.pairwise.is_none());
        assert!(empty.pairwise_vs_ref.is_none());

        // Legacy summary.json / UnitJudgeResult without penalty_per_1k or pairwise_vs_ref
        let legacy_unit: UnitJudgeResult = serde_json::from_str(
            r#"{
                "source_chars": 500,
                "mqm_score": 98.0,
                "penalty_total": 1.0,
                "errors": [],
                "brief_comment": "ok",
                "pairwise": null
            }"#,
        )
        .expect("deserialize legacy UnitJudgeResult");
        assert!(legacy_unit.pairwise_vs_ref.is_none());

        let legacy_summary: JudgeSummary = serde_json::from_str(
            r#"{
                "judge_version": "mqm_lit_v1",
                "judge_provider": "p",
                "judge_model": "m",
                "evaluated_units": 1,
                "total_source_chars": 500,
                "mqm_total": 98.0,
                "by_dimension": {"accuracy":100.0,"voice":100.0,"style":98.0,"terminology":100.0,"format":100.0},
                "critical_count": 0,
                "major_count": 0,
                "minor_count": 1,
                "pairwise": null
            }"#,
        )
        .expect("deserialize legacy JudgeSummary");
        assert!((legacy_summary.penalty_per_1k - 0.0).abs() < 1e-9);
        assert!(legacy_summary.pairwise_vs_ref.is_none());
    }

    #[test]
    fn judge_cache_key_changes_on_inputs_and_persists_atomically() {
        struct TempDirGuard(std::path::PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "bench_judge_cache_test_{}",
            uuid::Uuid::now_v7()
        ));
        std::fs::create_dir_all(&dir).expect("create temp cache dir");
        let _guard = TempDirGuard(dir.clone());
        let cache_path = dir.join("nested").join(".judge_cache.json");

        let unit = AlignedUnit {
            unit_idx: 0,
            label: "小节 1".into(),
            chapter_idx: 0,
            source_text: "小佐内さんはオルカへ向かった。".into(),
            reference_text: Some("小佐内往ORCA走去。".into()),
            translation_text: "小佐内朝ORCA走去。".into(),
            baseline_text: Some("小佐内去了ORCA。".into()),
            align_mode: "subsection".into(),
        };
        let terms = vec![crate::case::GoldenTerm {
            source: "オルカ".into(),
            acceptable_targets: vec!["ORCA".into(), "Orca".into()],
            note: "甜品店名".into(),
        }];

        let k_base = compute_unit_cache_key(
            "mqm_lit_v2",
            "prov",
            "model",
            0.0,
            "Japanese",
            &unit,
            &terms,
            true,
            false,
        );
        assert_eq!(k_base.len(), 64);
        assert_eq!(
            k_base,
            compute_unit_cache_key(
                "mqm_lit_v2",
                "prov",
                "model",
                0.0,
                "Japanese",
                &unit,
                &terms,
                true,
                false,
            )
        );

        let k_diff_ver = compute_unit_cache_key(
            "mqm_lit_v3",
            "prov",
            "model",
            0.0,
            "Japanese",
            &unit,
            &terms,
            true,
            false,
        );
        assert_ne!(k_base, k_diff_ver);

        let mut unit_tr = unit.clone();
        unit_tr.translation_text = "小佐内前往ORCA。".into();
        let k_diff_tr = compute_unit_cache_key(
            "mqm_lit_v2",
            "prov",
            "model",
            0.0,
            "Japanese",
            &unit_tr,
            &terms,
            true,
            false,
        );
        assert_ne!(k_base, k_diff_tr);

        let k_diff_terms = compute_unit_cache_key(
            "mqm_lit_v2",
            "prov",
            "model",
            0.0,
            "Japanese",
            &unit,
            &[],
            true,
            false,
        );
        assert_ne!(k_base, k_diff_terms);

        let k_diff_ref_pw = compute_unit_cache_key(
            "mqm_lit_v2",
            "prov",
            "model",
            0.0,
            "Japanese",
            &unit,
            &terms,
            true,
            true,
        );
        assert_ne!(k_base, k_diff_ref_pw);

        let k_diff_temp = compute_unit_cache_key(
            "mqm_lit_v2",
            "prov",
            "model",
            0.2,
            "Japanese",
            &unit,
            &terms,
            true,
            false,
        );
        assert_ne!(k_base, k_diff_temp);

        let k_diff_lang = compute_unit_cache_key(
            "mqm_lit_v2",
            "prov",
            "model",
            0.0,
            "English",
            &unit,
            &terms,
            true,
            false,
        );
        assert_ne!(k_base, k_diff_lang);

        // When run_pairwise_base is true, baseline_text changes the key
        let mut unit_other_base = unit.clone();
        unit_other_base.baseline_text = Some("不同的基线译文".into());
        assert_ne!(
            k_base,
            compute_unit_cache_key(
                "mqm_lit_v2",
                "prov",
                "model",
                0.0,
                "Japanese",
                &unit_other_base,
                &terms,
                true,
                false,
            )
        );

        // When run_pairwise_base is false, baseline_text does not alter the key
        assert_eq!(
            compute_unit_cache_key(
                "mqm_lit_v2",
                "prov",
                "model",
                0.0,
                "Japanese",
                &unit,
                &terms,
                false,
                false,
            ),
            compute_unit_cache_key(
                "mqm_lit_v2",
                "prov",
                "model",
                0.0,
                "Japanese",
                &unit_other_base,
                &terms,
                false,
                false,
            )
        );

        // Load nonexistent cache -> empty
        let mut cache = JudgeCache::load(&cache_path);
        assert!(cache.get(&k_base).is_none());

        let result = UnitJudgeResult {
            source_chars: 15,
            mqm_score: 100.0,
            penalty_total: 0.0,
            errors: vec![],
            brief_comment: "自然贴切".into(),
            pairwise: None,
            pairwise_vs_ref: None,
        };
        cache
            .insert_and_save(k_base.clone(), result)
            .expect("insert_and_save");
        assert!(cache_path.is_file());

        // No leftover .tmp files in parent directory
        let parent = cache_path.parent().expect("parent");
        for entry in std::fs::read_dir(parent).expect("read cache dir") {
            let name = entry.expect("dir entry").file_name();
            assert!(
                !name.to_string_lossy().ends_with(".tmp"),
                "stray temp file left behind: {:?}",
                name
            );
        }

        // Reload and verify hit
        let reloaded = JudgeCache::load(&cache_path);
        let hit = reloaded.get(&k_base).expect("cache hit after reload");
        assert_eq!(hit.brief_comment, "自然贴切");
        assert_eq!(hit.source_chars, 15);

        // Corrupt JSON gracefully falls back to empty cache
        std::fs::write(&cache_path, "{ not valid json").expect("write corrupt cache");
        let recovered = JudgeCache::load(&cache_path);
        assert!(recovered.get(&k_base).is_none());
    }

    #[test]
    fn pairwise_output_parses_reasoning_first_json_and_legacy_json() {
        let reasoning_json = r#"{"analysis_a":"译文A语义准确且口吻贴合。","analysis_b":"译文B存在直译腔。","winner":"A","rationale":"A更自然准确"}"#;
        let parsed: PairwiseJudgeOutput =
            parse_lenient_json(reasoning_json).expect("parse reasoning-first pairwise");
        assert_eq!(parsed.analysis_a, "译文A语义准确且口吻贴合。");
        assert_eq!(parsed.analysis_b, "译文B存在直译腔。");
        assert_eq!(parsed.winner, "A");
        assert_eq!(parsed.rationale, "A更自然准确");

        let legacy_json = r#"{"winner":"B","rationale":"B更流畅"}"#;
        let legacy: PairwiseJudgeOutput =
            parse_lenient_json(legacy_json).expect("parse legacy pairwise");
        assert!(legacy.analysis_a.is_empty());
        assert!(legacy.analysis_b.is_empty());
        assert_eq!(legacy.winner, "B");
        assert_eq!(legacy.rationale, "B更流畅");

        let schema = serde_json::to_value(schemars::schema_for!(PairwiseJudgeOutput))
            .expect("serialize PairwiseJudgeOutput schema");
        let props = schema
            .get("properties")
            .and_then(|v| v.as_object())
            .expect("schema properties");
        assert!(props.contains_key("analysis_a"));
        assert!(props.contains_key("analysis_b"));
        assert!(props.contains_key("winner"));
        assert!(props.contains_key("rationale"));
    }

    #[test]
    fn pairwise_vs_ref_prompt_omits_reference_section_while_vs_base_includes_it() {
        let unit = AlignedUnit {
            unit_idx: 0,
            label: "小节 1".into(),
            chapter_idx: 0,
            source_text: "小佐内さんは静かに笑った。".into(),
            reference_text: Some("小佐内静静地笑了。".into()),
            translation_text: "小佐内轻轻一笑。".into(),
            baseline_text: Some("小佐内安静地笑了。".into()),
            align_mode: "subsection".into(),
        };

        let sys_vs_ref = build_pairwise_system_prompt("Japanese", false);
        let user_vs_ref =
            build_pairwise_user_prompt(&unit, "Japanese", "小佐内轻轻一笑。", "小佐内静静地笑了。", false);
        assert!(!sys_vs_ref.contains("【人工参照译文"));
        assert!(!user_vs_ref.contains("【人工参照译文"));
        assert!(sys_vs_ref.contains("analysis_a"));
        assert!(sys_vs_ref.contains("analysis_b"));

        let sys_vs_base = build_pairwise_system_prompt("Japanese", true);
        let user_vs_base =
            build_pairwise_user_prompt(&unit, "Japanese", "小佐内轻轻一笑。", "小佐内安静地笑了。", true);
        assert!(sys_vs_base.contains("【人工参照译文"));
        assert!(user_vs_base.contains("【人工参照译文】"));
        assert!(user_vs_base.contains("小佐内静静地笑了。"));

        let terms = vec![crate::case::GoldenTerm {
            source: "ORCA".into(),
            acceptable_targets: vec!["ORCA".into(), "奥尔卡".into()],
            note: "店名".into(),
        }];
        let mqm_user_en = build_mqm_user_prompt(&unit, "English", &terms);
        assert!(mqm_user_en.contains("【英文原文】"));
        assert!(!mqm_user_en.contains("【日文原文】"));
        assert!(mqm_user_en.contains("ORCA -> ORCA / 奥尔卡"));
        assert!(mqm_user_en.contains("店名"));
    }

    #[test]
    fn strict_schemas_require_all_properties_forbid_additional_and_strip_default() {
        fn assert_strict_invariants(val: &serde_json::Value, path: &str) {
            match val {
                serde_json::Value::Object(obj) => {
                    assert!(
                        !obj.contains_key("default"),
                        "strict schema must not contain 'default' at {path}: {obj:?}"
                    );
                    if let Some(serde_json::Value::Object(props)) = obj.get("properties") {
                        assert_eq!(
                            obj.get("additionalProperties"),
                            Some(&serde_json::Value::Bool(false)),
                            "object schema at {path} must set additionalProperties=false"
                        );
                        let req: std::collections::BTreeSet<&str> = obj
                            .get("required")
                            .and_then(|r| r.as_array())
                            .expect("object schema must have required array")
                            .iter()
                            .filter_map(|v| v.as_str())
                            .collect();
                        let prop_keys: std::collections::BTreeSet<&str> =
                            props.keys().map(String::as_str).collect();
                        assert_eq!(
                            req, prop_keys,
                            "required must match all properties at {path}"
                        );
                    }
                    for (k, v) in obj {
                        assert_strict_invariants(v, &format!("{path}.{k}"));
                    }
                }
                serde_json::Value::Array(arr) => {
                    for (idx, item) in arr.iter().enumerate() {
                        assert_strict_invariants(item, &format!("{path}[{idx}]"));
                    }
                }
                _ => {}
            }
        }

        let pairwise = build_strict_schema::<PairwiseJudgeOutput>("PairwiseJudgeOutput");
        assert_strict_invariants(&pairwise, "pairwise");
        let pw_req: Vec<&str> = pairwise["required"]
            .as_array()
            .expect("pairwise required")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        for field in ["analysis_a", "analysis_b", "winner", "rationale"] {
            assert!(
                pw_req.contains(&field),
                "pairwise required missing '{field}': {pw_req:?}"
            );
        }

        let mqm = build_strict_schema::<MqmJudgeOutput>("MqmJudgeOutput");
        assert_strict_invariants(&mqm, "mqm");
        let mqm_req: Vec<&str> = mqm["required"]
            .as_array()
            .expect("mqm required")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        for field in ["errors", "brief_comment"] {
            assert!(
                mqm_req.contains(&field),
                "mqm required missing '{field}': {mqm_req:?}"
            );
        }

        let defs = mqm
            .get("$defs")
            .or_else(|| mqm.get("definitions"))
            .and_then(|v| v.as_object())
            .expect("mqm schema must contain $defs/definitions");
        let mqm_err = defs.get("MqmError").expect("MqmError def");
        assert_eq!(
            mqm_err.get("additionalProperties"),
            Some(&serde_json::Value::Bool(false))
        );
        let err_req: Vec<&str> = mqm_err["required"]
            .as_array()
            .expect("MqmError required")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        for field in [
            "dimension",
            "severity",
            "source_quote",
            "candidate_quote",
            "reason",
            "suggestion",
        ] {
            assert!(
                err_req.contains(&field),
                "MqmError required missing '{field}': {err_req:?}"
            );
        }
    }

    #[test]
    fn judge_cache_key_normalizes_neg_zero_nan_blank_texts_and_effective_flags() {
        let unit_none = AlignedUnit {
            unit_idx: 0,
            label: "小节 1".into(),
            chapter_idx: 0,
            source_text: "原文".into(),
            reference_text: None,
            translation_text: "译文".into(),
            baseline_text: None,
            align_mode: "subsection".into(),
        };
        let unit_blank = AlignedUnit {
            reference_text: Some("   \n\t ".into()),
            baseline_text: Some("   ".into()),
            ..unit_none.clone()
        };

        // -0.0 vs +0.0
        assert_eq!(
            compute_unit_cache_key("v2", "p", "m", -0.0, "Japanese", &unit_none, &[], false, false),
            compute_unit_cache_key("v2", "p", "m", 0.0, "Japanese", &unit_none, &[], false, false),
        );

        // Distinct NaN payloads canonicalize identically
        let nan_a = f32::NAN;
        let nan_b = f32::from_bits(0x7fc0_0042);
        assert!(nan_b.is_nan());
        assert_eq!(
            compute_unit_cache_key("v2", "p", "m", nan_a, "Japanese", &unit_none, &[], false, false),
            compute_unit_cache_key("v2", "p", "m", nan_b, "Japanese", &unit_none, &[], false, false),
        );

        // Whitespace-only reference/baseline normalize identically to None
        assert_eq!(
            compute_unit_cache_key("v2", "p", "m", 0.0, "Japanese", &unit_none, &[], false, false),
            compute_unit_cache_key("v2", "p", "m", 0.0, "Japanese", &unit_blank, &[], false, false),
        );

        // Toggling run_pairwise_base / run_pairwise_ref when opponent is None or blank has no effect
        assert_eq!(
            compute_unit_cache_key("v2", "p", "m", 0.0, "Japanese", &unit_none, &[], false, false),
            compute_unit_cache_key("v2", "p", "m", 0.0, "Japanese", &unit_none, &[], true, true),
        );
        assert_eq!(
            compute_unit_cache_key("v2", "p", "m", 0.0, "Japanese", &unit_blank, &[], false, false),
            compute_unit_cache_key("v2", "p", "m", 0.0, "Japanese", &unit_blank, &[], true, true),
        );
    }

    #[test]
    fn judge_cache_insert_and_save_rolls_back_in_memory_on_persist_failure() {
        struct TempDirGuard(std::path::PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "bench_judge_cache_rollback_{}",
            uuid::Uuid::now_v7()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let _guard = TempDirGuard(dir.clone());

        let make_res = |comment: &str| UnitJudgeResult {
            source_chars: 100,
            mqm_score: 100.0,
            penalty_total: 0.0,
            errors: vec![],
            brief_comment: comment.into(),
            pairwise: None,
            pairwise_vs_ref: None,
        };

        // Case 1: path points to an existing directory -> rename fails, new key rolled back
        let blocking_dir = dir.join("is_a_directory");
        std::fs::create_dir_all(&blocking_dir).expect("create blocking dir");
        let mut dir_cache = JudgeCache::load(&blocking_dir);
        let err = dir_cache.insert_and_save("k_new".into(), make_res("new"));
        assert!(err.is_err(), "persisting over a directory must fail");
        assert!(
            dir_cache.get("k_new").is_none(),
            "failed insert must be rolled back from in-memory map"
        );
        for entry in std::fs::read_dir(&dir).expect("read dir") {
            let name = entry.expect("entry").file_name();
            assert!(
                !name.to_string_lossy().ends_with(".tmp"),
                "no stray .tmp file should remain after rollback: {:?}",
                name
            );
        }

        // Case 2: overwriting an existing key fails -> previous value restored
        let file_path = dir.join("cache.json");
        let mut cache = JudgeCache::load(&file_path);
        cache
            .insert_and_save("k1".into(), make_res("v1"))
            .expect("initial save succeeds");
        std::fs::remove_file(&file_path).expect("remove cache file");
        std::fs::create_dir_all(&file_path).expect("replace cache path with directory");

        let err2 = cache.insert_and_save("k1".into(), make_res("v2"));
        assert!(err2.is_err(), "overwrite over directory must fail");
        let restored = cache.get("k1").expect("previous entry must be restored");
        assert_eq!(restored.brief_comment, "v1");
    }
}
