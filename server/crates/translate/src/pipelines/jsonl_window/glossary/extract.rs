//! 固定轮次的术语提取循环。
//!
//! 每一轮都是「取数据集 → 模型给出术语增删与新种子 → 机械校验 → 写账本」：
//! 1. 入口轮从全书若干互不相连的区域各取一段连续原文；
//! 2. 之后每轮处理一批未消耗的种子：先用全书字面统计取证，再让模型依据证据增删术语；
//! 3. 至少完成 2 轮且账本里没有未消耗的种子时结束，最后用条目关系线索做一次裁决。
//!
//! 模型给出的术语必须在全书里字面命中才会保留。每一轮结束都把账本交给调用方落库，中断后可续跑。

use async_trait::async_trait;
use common::error::{AppError, AppResult};
use tokio_util::sync::CancellationToken;

use super::evidence::{Corpus, LiteralEvidence, LiteralPattern, analyze_relations, match_literals};
use super::prompts::{
    ExtractionResponse, SampledRegion, TermOp, entry_user, extraction_system, fallback_system,
    parse_response, relation_system, relation_user, response_schema, seed_round_user,
};
use super::{GlossaryEntry, GlossaryState, Seed};
use crate::pipelines::jsonl_window::params::JsonlWindowParams;
use crate::pipelines::jsonl_window::runner::{CompleteError, Completer};

/// 单条术语原文的长度上限，过长的多半不是专名。
const MAX_TERM_CHARS: usize = 48;

/// 同一份提示词解析失败时的额外请求次数。
const PARSE_RETRIES: usize = 1;

/// 每个检索词最多展示多少条命中语境。
const CONTEXT_SAMPLES_PER_LITERAL: usize = 3;

/// 每条种子最多携带多少个检索词。
const MAX_LITERALS_PER_SEED: usize = 3;

/// 循环至少要跑满的轮次：入口轮只看了采样的几段，至少再查一轮种子。
const MIN_ROUNDS: u32 = 2;

/// 每轮结束后的回调：把账本落库。
#[async_trait]
pub trait GlossarySink: Send {
    async fn save(&mut self, state: &GlossaryState) -> AppResult<()>;
}

/// 提取循环是否已经跑完：轮数用尽，或已满足停止条件。原文不变时，跑完的账本可以直接复用。
pub fn is_extraction_finished(state: &GlossaryState, max_rounds: u32) -> bool {
    state.completed_rounds >= max_rounds
        || (state.completed_rounds >= MIN_ROUNDS && !state.has_unconsumed_seeds())
}

/// 全书采样器：把语料按条目数等分成若干区域，每个区域各有一个游标。
///
/// 再次采样时从上一次停下的位置继续，所以前后两次采样的片段互不重叠；
/// 区域取尽之后（短篇）从头再来。
#[derive(Debug, Clone)]
pub struct RegionSampler {
    zones: Vec<Zone>,
    chars_per_region: usize,
}

#[derive(Debug, Clone, Copy)]
struct Zone {
    start: usize,
    end: usize,
    cursor: usize,
}

impl RegionSampler {
    /// `region_count` 会被收敛到 `[1, 条目数]`。
    pub fn new(item_count: usize, region_count: usize, chars_per_region: usize) -> Self {
        let region_count = region_count.max(1).min(item_count.max(1));
        let zones = (0..region_count)
            .map(|index| {
                let start = index * item_count / region_count;
                Zone {
                    start,
                    end: (index + 1) * item_count / region_count,
                    cursor: start,
                }
            })
            .collect();
        Self {
            zones,
            chars_per_region: chars_per_region.max(1),
        }
    }

    /// 每个区域取一段连续的条目，直到达到目标字符数或区域取尽。
    pub fn sample(&mut self, corpus: &Corpus<'_>) -> Vec<SampledRegion> {
        let flat: Vec<(usize, &str)> = corpus
            .iter()
            .map(|(item, text)| (item.chapter_index, text))
            .collect();
        self.zones
            .iter_mut()
            .filter_map(|zone| {
                if zone.start == zone.end {
                    return None;
                }
                if zone.cursor >= zone.end {
                    zone.cursor = zone.start;
                }
                let mut chars = 0usize;
                let mut picked: Vec<&str> = Vec::new();
                while zone.cursor < zone.end {
                    let (_, text) = flat[zone.cursor];
                    zone.cursor += 1;
                    picked.push(text);
                    chars += text.chars().count();
                    if chars >= self.chars_per_region {
                        break;
                    }
                }
                let (first_chapter, _) = flat[zone.start];
                Some(SampledRegion {
                    chapter_no: first_chapter + 1,
                    text: picked.join("\n"),
                })
            })
            .collect()
    }
}

/// 执行（或续跑）术语提取，返回最终的账本。
///
/// `state` 传入已有的账本即可从上次停下的轮次继续；`source_fp` 记录这批术语所依据的原文指纹。
#[allow(clippy::too_many_arguments)]
pub async fn extract_glossary(
    completer: &dyn Completer,
    corpus: &Corpus<'_>,
    mut state: GlossaryState,
    source_fp: &str,
    params: &JsonlWindowParams,
    target_language: &str,
    cancel: &CancellationToken,
    sink: &mut dyn GlossarySink,
) -> AppResult<GlossaryState> {
    state.source_fp = source_fp.to_owned();
    let mut dirty = true;
    if corpus.item_count() != 0 {
        let mut sampler = RegionSampler::new(
            corpus.item_count(),
            params.glossary_sample_regions,
            params.glossary_region_chars,
        );
        let system = extraction_system(params, target_language);
        let fallback = fallback_system(&system);

        while state.completed_rounds < params.glossary_max_rounds && !cancel.is_cancelled() {
            let round = state.completed_rounds + 1;
            let seeds_batch = if round == 1 {
                Vec::new()
            } else {
                state.unconsumed_seeds(params.glossary_seeds_per_round)
            };
            // 没有未消耗的种子（入口轮，或轮次不足）时换个区域重新采样
            let user = if seeds_batch.is_empty() {
                entry_user(&sampler.sample(corpus))
            } else {
                let evidences = collect_evidence(corpus, &seeds_batch);
                seed_round_user(&state.entries, &seeds_batch, &evidences, corpus)
            };

            match ask(completer, &system, &fallback, &user, cancel).await {
                Ok(Some(response)) => {
                    let stats = apply_terms(&mut state.entries, &response.terms, corpus);
                    tracing::debug!(
                        round,
                        upserted = stats.upserted,
                        deleted = stats.deleted,
                        no_hit = stats.rejected_no_hit,
                        invalid = stats.rejected_invalid,
                        "jsonl_window: glossary round applied"
                    );
                    let patterns: Vec<String> = seeds_batch
                        .iter()
                        .map(|seed| seed.pattern.clone())
                        .collect();
                    state.mark_consumed(&patterns);
                    state.push_seeds(
                        round,
                        response
                            .seeds
                            .into_iter()
                            .map(|seed| Seed::new(seed.pattern, clean_literals(seed.literals))),
                    );
                }
                // 这一轮没有拿到可用回复：种子保持未消耗，下一轮重试
                Ok(None) => {}
                Err(CompleteError::Transport(message)) => {
                    sink.save(&state).await?;
                    return Err(AppError::Internal(anyhow::anyhow!(
                        "jsonl_window: glossary extraction failed: {message}"
                    )));
                }
                Err(CompleteError::Incomplete(_)) => {}
                // 任务已取消：保存账本后按取消收尾，不算失败
                Err(CompleteError::Cancelled) => {
                    sink.save(&state).await?;
                    return Ok(state);
                }
            }

            state.completed_rounds = round;
            sink.save(&state).await?;
            dirty = false;
            if round >= MIN_ROUNDS && !state.has_unconsumed_seeds() {
                break;
            }
        }

        if !cancel.is_cancelled()
            && adjudicate_relations(completer, &mut state, params, target_language, corpus, cancel)
                .await?
        {
            dirty = true;
        }
    }

    if state.entries.len() > params.glossary_max_entries {
        state.entries.truncate(params.glossary_max_entries);
        dirty = true;
    }
    if dirty {
        sink.save(&state).await?;
    }
    Ok(state)
}

/// 用条目之间的字面关系线索做一次裁决；没有任何线索时不调用模型。
///
/// 返回是否有条目被改动。
async fn adjudicate_relations(
    completer: &dyn Completer,
    state: &mut GlossaryState,
    params: &JsonlWindowParams,
    target_language: &str,
    corpus: &Corpus<'_>,
    cancel: &CancellationToken,
) -> AppResult<bool> {
    if state.entries.is_empty() {
        return Ok(false);
    }
    let snapshot = state.entries.clone();
    let relations = match tokio::task::spawn_blocking(move || analyze_relations(&snapshot)).await {
        Ok(relations) => relations,
        Err(err) => {
            tracing::warn!(error = %err, "jsonl_window: relation analysis failed, skipping adjudication");
            return Ok(false);
        }
    };
    if relations.is_empty() {
        return Ok(false);
    }

    let system = relation_system(params, target_language);
    let fallback = fallback_system(&system);
    let user = relation_user(&state.entries, &relations);
    match ask(completer, &system, &fallback, &user, cancel).await {
        Ok(Some(response)) => {
            let stats = apply_terms(&mut state.entries, &response.terms, corpus);
            tracing::debug!(
                upserted = stats.upserted,
                deleted = stats.deleted,
                no_hit = stats.rejected_no_hit,
                invalid = stats.rejected_invalid,
                "jsonl_window: glossary relations adjudicated"
            );
            Ok(stats.upserted + stats.deleted > 0)
        }
        Ok(None) => Ok(false),
        Err(CompleteError::Incomplete(_)) => Ok(false),
        // 任务已取消：裁决没有生效，按未改动处理，由调用方按取消收尾
        Err(CompleteError::Cancelled) => Ok(false),
        Err(CompleteError::Transport(message)) => Err(AppError::Internal(anyhow::anyhow!(
            "jsonl_window: glossary adjudication failed: {message}"
        ))),
    }
}

/// 发出一次结构化请求并解析；解析失败时用同一份提示词再试，仍失败返回 `None`。
async fn ask(
    completer: &dyn Completer,
    system: &str,
    fallback: &str,
    user: &str,
    cancel: &CancellationToken,
) -> Result<Option<ExtractionResponse>, CompleteError> {
    for attempt in 0..=PARSE_RETRIES {
        let text = completer
            .complete_json(system, user, fallback, response_schema(), cancel)
            .await?;
        match parse_response(&text) {
            Some(parsed) => return Ok(Some(parsed)),
            None => tracing::warn!(
                attempt,
                "jsonl_window: glossary response is not valid JSON, asking again"
            ),
        }
    }
    Ok(None)
}

fn collect_evidence(corpus: &Corpus<'_>, seeds: &[Seed]) -> Vec<LiteralEvidence> {
    seeds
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
            match_literals(corpus, &patterns, CONTEXT_SAMPLES_PER_LITERAL)
        })
        .collect()
}

/// 清理种子携带的检索词：去空白、去重、限长、限制数量。
fn clean_literals(literals: Vec<String>) -> Vec<String> {
    let mut cleaned: Vec<String> = Vec::new();
    for literal in literals {
        let literal = literal.trim();
        if literal.is_empty()
            || literal.chars().count() > MAX_TERM_CHARS
            || cleaned.iter().any(|kept| kept == literal)
        {
            continue;
        }
        cleaned.push(literal.to_owned());
        if cleaned.len() >= MAX_LITERALS_PER_SEED {
            break;
        }
    }
    cleaned
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TermApplyStats {
    /// 新增或覆盖的条目数。
    pub upserted: usize,
    /// 实际删除的条目数。
    pub deleted: usize,
    /// 因在全书里字面命中为零而被丢弃的条目数（多半是编造的）。
    pub rejected_no_hit: usize,
    /// 因原文为空、过长或译文为空而被丢弃的条目数。
    pub rejected_invalid: usize,
}

fn is_delete(term: &TermOp) -> bool {
    term.op.trim().eq_ignore_ascii_case("delete")
}

fn candidate_of(term: &TermOp) -> GlossaryEntry {
    GlossaryEntry {
        src: term.src.trim().to_owned(),
        dst: term.dst.trim().to_owned(),
        info: term.info.trim().to_owned(),
        case_sensitive: term.case_sensitive,
    }
}

fn is_well_formed(candidate: &GlossaryEntry) -> bool {
    !candidate.src.is_empty()
        && candidate.src.chars().count() <= MAX_TERM_CHARS
        && !candidate.dst.is_empty()
}

/// 把模型给出的增删作用到术语表，并用全书字面统计做机械校验。
///
/// 同一条术语以归一化后的原文为键：`upsert` 覆盖同键的旧条目，`delete` 删除同键的条目。
pub fn apply_terms(
    entries: &mut Vec<GlossaryEntry>,
    terms: &[TermOp],
    corpus: &Corpus<'_>,
) -> TermApplyStats {
    let mut stats = TermApplyStats::default();

    // 一次扫描统计所有 upsert 候选的命中条目数
    let patterns: Vec<LiteralPattern> = terms
        .iter()
        .filter(|term| !is_delete(term))
        .map(candidate_of)
        .filter(is_well_formed)
        .map(|candidate| LiteralPattern {
            key: candidate.match_key(),
            text: candidate.src.clone(),
            case_sensitive: candidate.case_sensitive,
        })
        .collect();
    let evidence = match_literals(corpus, &patterns, 0);
    let hit_keys: Vec<String> = evidence
        .patterns
        .iter()
        .filter(|pattern| pattern.matched_item_count > 0)
        .map(|pattern| pattern.key.clone())
        .collect();

    for term in terms {
        let candidate = candidate_of(term);
        let existing = entries
            .iter()
            .position(|entry| entry.match_key() == candidate.match_key());

        if is_delete(term) {
            if let Some(position) = existing {
                entries.remove(position);
                stats.deleted += 1;
            }
            continue;
        }
        if !is_well_formed(&candidate) {
            stats.rejected_invalid += 1;
            continue;
        }
        if !hit_keys.contains(&candidate.match_key()) {
            stats.rejected_no_hit += 1;
            continue;
        }
        match existing {
            Some(position) => entries[position] = candidate,
            None => entries.push(candidate),
        }
        stats.upserted += 1;
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipelines::jsonl_window::glossary::prompts::SeedOp;
    use crate::pipelines::jsonl_window::runner::CompleteError;
    use crate::pipelines::jsonl_window::runner::test_support::FakeCompleter;

    /// 三章六条的语料，覆盖「セラ」「ヴァレン」两族名字。
    fn corpus() -> Corpus<'static> {
        Corpus::from_texts(vec![
            vec!["「セラ、おはよう」", "セラは王女である。"],
            vec!["ノア・ヴァレンは長男である。", "ヴァレン家の者だ。"],
            vec!["まったく関係のない文。", "セラ王女は笑った。"],
        ])
    }

    fn term(op: &str, src: &str, dst: &str, info: &str) -> TermOp {
        TermOp {
            op: op.into(),
            src: src.into(),
            dst: dst.into(),
            info: info.into(),
            case_sensitive: false,
        }
    }

    fn response(terms: &[TermOp], seeds: &[(&str, &[&str])]) -> String {
        let response = ExtractionResponse {
            terms: terms.to_vec(),
            seeds: seeds
                .iter()
                .map(|(pattern, literals)| SeedOp {
                    pattern: pattern.to_string(),
                    literals: literals.iter().map(|literal| literal.to_string()).collect(),
                })
                .collect(),
        };
        serde_json::to_string(&response).expect("serialize response")
    }

    #[derive(Default)]
    struct RecordingSink {
        saves: Vec<GlossaryState>,
    }

    #[async_trait]
    impl GlossarySink for RecordingSink {
        async fn save(&mut self, state: &GlossaryState) -> AppResult<()> {
            self.saves.push(state.clone());
            Ok(())
        }
    }

    /// 按提示词里的段落标记判断当前是哪一类轮次。
    fn round_of(user: &str) -> &'static str {
        if user.contains("【字面关系线索】") {
            "relation"
        } else if user.contains("【本轮调查的种子】") {
            "seed"
        } else {
            "entry"
        }
    }

    #[test]
    fn sampler_takes_disjoint_regions_and_advances_its_cursors() {
        // 30 个单字符条目，三个区域各 10 条
        let texts: Vec<String> = "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほ"
            .chars()
            .map(|ch| ch.to_string())
            .collect();
        let chapter: Vec<&str> = texts.iter().map(String::as_str).collect();
        let corpus = Corpus::from_texts(vec![chapter]);
        let mut sampler = RegionSampler::new(30, 3, 4);

        let first = sampler.sample(&corpus);
        assert_eq!(first.len(), 3, "三个区域各取一段");
        assert_eq!(first[0].text, "あ\nい\nう\nえ", "取到目标字符数为止");
        assert_eq!(first[0].chapter_no, 1);
        assert_eq!(first[1].text, "さ\nし\nす\nせ");
        assert_eq!(first[2].text, "な\nに\nぬ\nね");

        let second = sampler.sample(&corpus);
        assert_eq!(
            second[0].text, "お\nか\nき\nく",
            "第二次采样从上一次停下的位置继续"
        );
        assert_eq!(second[2].text, "の\nは\nひ\nふ");

        // 第三次取到区域末尾，第四次区域已取尽 → 从头再来
        let third = sampler.sample(&corpus);
        assert_eq!(third[0].text, "け\nこ");
        let fourth = sampler.sample(&corpus);
        assert_eq!(fourth[0].text, "あ\nい\nう\nえ");
    }

    #[test]
    fn sampler_handles_tiny_and_empty_corpora() {
        let mut empty_sampler = RegionSampler::new(0, 3, 100);
        assert!(
            empty_sampler
                .sample(&Corpus::from_texts(vec![vec![]]))
                .is_empty()
        );

        let tiny = Corpus::from_texts(vec![vec!["唯一の文。"]]);
        let mut sampler = RegionSampler::new(1, 3, 4000);
        assert_eq!(sampler.sample(&tiny)[0].text, "唯一の文。");
    }

    #[test]
    fn sampler_spans_chapters_and_labels_the_first_one() {
        let corpus = corpus();
        let mut sampler = RegionSampler::new(corpus.item_count(), 2, 1000);
        let regions = sampler.sample(&corpus);
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].chapter_no, 1);
        assert_eq!(
            regions[0].text,
            "「セラ、おはよう」\nセラは王女である。\nノア・ヴァレンは長男である。"
        );
        assert_eq!(regions[1].chapter_no, 2, "标号取片段第一条所在章节");
    }

    #[test]
    fn apply_terms_keeps_only_terms_that_literally_occur() {
        let corpus = corpus();
        let mut entries = Vec::new();
        let stats = apply_terms(
            &mut entries,
            &[
                term("upsert", " セラ ", " 赛拉 ", " 女性角色 "),
                term("upsert", "存在しない", "幻觉", ""), // 全书没有命中
                term("upsert", "   ", "空原文", ""),      // 原文为空
                term("upsert", "王都", "   ", ""),        // 译文为空
                term("upsert", &"長".repeat(60), "过长", ""), // 原文过长
                term("delete", "谁都没有", "", ""),       // 删除不存在的条目
            ],
            &corpus,
        );
        assert_eq!(
            stats,
            TermApplyStats {
                upserted: 1,
                deleted: 0,
                rejected_no_hit: 1,
                rejected_invalid: 3
            },
            "删除不存在的条目既不算删除也不算拒绝"
        );
        assert_eq!(
            entries,
            vec![GlossaryEntry::new("セラ", "赛拉", "女性角色")],
            "字段首尾空白被裁掉"
        );

        let stats = apply_terms(
            &mut entries,
            &[
                term("upsert", "セラ", "塞拉", "用户改过的译名"),
                term("upsert", "ノア・ヴァレン", "诺亚·瓦伦", "男性角色"),
                term("DELETE", "ノア・ヴァレン", "", ""),
            ],
            &corpus,
        );
        assert_eq!(
            stats,
            TermApplyStats {
                upserted: 2,
                deleted: 1,
                ..TermApplyStats::default()
            }
        );
        assert_eq!(
            entries,
            vec![GlossaryEntry::new("セラ", "塞拉", "用户改过的译名")],
            "同键的 upsert 覆盖旧条目而不追加"
        );
        assert_eq!(
            apply_terms(&mut entries, &[], &corpus),
            TermApplyStats::default()
        );
    }

    #[test]
    fn apply_terms_dedupes_by_normalized_source_regardless_of_width() {
        let corpus = Corpus::from_texts(vec![vec!["Ｓｅｒａ が来た。", "Sera came back."]]);
        let mut entries = Vec::new();
        let stats = apply_terms(
            &mut entries,
            &[
                term("upsert", "Ｓｅｒａ", "赛拉", ""),
                term("upsert", "sera", "塞拉", "半角写法覆盖同一条"),
            ],
            &corpus,
        );
        assert_eq!(stats.upserted, 2);
        assert_eq!(entries.len(), 1, "全角与半角是同一个键");
        assert_eq!(entries[0].dst, "塞拉");
    }

    #[test]
    fn clean_literals_trims_dedupes_and_caps() {
        assert_eq!(
            clean_literals(vec![
                "  ヴァレン ".into(),
                "ヴァレン".into(),
                "".into(),
                "セラ".into(),
                "王".into(),
                "余分".into(),
            ]),
            vec!["ヴァレン".to_owned(), "セラ".to_owned(), "王".to_owned()],
            "最多保留 3 个"
        );
        assert!(
            clean_literals(vec!["長".repeat(60)]).is_empty(),
            "过长的检索词丢弃"
        );
        assert!(clean_literals(Vec::new()).is_empty());
    }

    #[test]
    fn collect_evidence_reports_one_evidence_per_seed() {
        let evidences = collect_evidence(
            &corpus(),
            &[
                Seed::new("查ヴァレン", vec!["ヴァレン".into()]),
                Seed::new("没有检索词", vec![]),
            ],
        );
        assert_eq!(evidences.len(), 2);
        assert_eq!(evidences[0].patterns[0].matched_item_count, 2);
        assert_eq!(evidences[0].patterns[0].samples.len(), 2);
        assert!(evidences[1].patterns.is_empty());
    }

    #[tokio::test]
    async fn cancelled_request_saves_the_ledger_and_returns() {
        let corpus = corpus();
        let completer = FakeCompleter::with(|_, _, _| Err(CompleteError::Cancelled));
        let mut sink = RecordingSink::default();

        let state = extract_glossary(
            &completer,
            &corpus,
            GlossaryState::default(),
            "fp-1",
            &JsonlWindowParams::default(),
            "中文",
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect("cancel is not a failure");

        assert_eq!(state.completed_rounds, 0);
        assert_eq!(sink.saves.len(), 1, "账本在退出前保存");
    }

    #[tokio::test]
    async fn entry_round_then_seed_round_then_stop_when_no_seeds_remain() {
        let corpus = corpus();
        let completer = FakeCompleter::with(|call, _, user| {
            Ok(match (call, round_of(user)) {
                (0, "entry") => response(
                    &[
                        term("upsert", "セラ", "赛拉", "女性角色，王女"),
                        term("upsert", "存在しない", "幻觉", ""),
                    ],
                    &[("核验ヴァレン家族的归属", &["ヴァレン"])],
                ),
                (_, "seed") => response(
                    &[
                        term("upsert", "ヴァレン", "瓦伦", "家族姓氏"),
                        term("delete", "セラ", "", ""),
                    ],
                    &[],
                ),
                _ => unreachable!("没有种子就没有裁决轮"),
            })
        });
        let mut sink = RecordingSink::default();

        let state = extract_glossary(
            &completer,
            &corpus,
            GlossaryState::default(),
            "fp-1",
            &JsonlWindowParams::default(),
            "中文",
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect("extract");

        assert_eq!(state.source_fp, "fp-1");
        assert_eq!(
            state.completed_rounds, 2,
            "两轮之后没有未消耗的种子，循环结束"
        );
        assert_eq!(
            state.entries,
            vec![GlossaryEntry::new("ヴァレン", "瓦伦", "家族姓氏")],
            "编造的术语被丢弃，删除生效"
        );
        assert!(!state.has_unconsumed_seeds());
        assert_eq!(
            completer.call_count(),
            2,
            "只剩一条术语时没有字面关系线索，不调用裁决"
        );
        assert_eq!(
            sink.saves.len(),
            2,
            "每轮结束都落一次账本，没有改动时不重复落库"
        );
        assert_eq!(sink.saves[0].completed_rounds, 1);
        assert_eq!(sink.saves[0].entries.len(), 1);
        assert_eq!(sink.saves[0].seeds[&1][0].pattern, "核验ヴァレン家族的归属");
        assert!(!sink.saves[0].seeds[&1][0].consumed, "新种子提出时未消耗");
    }

    #[tokio::test]
    async fn resamples_when_below_two_rounds_and_adjudicates_relations_at_the_end() {
        let corpus = corpus();
        let completer = FakeCompleter::with(|call, _, user| match call {
            0 => Ok(response(
                &[
                    term("upsert", "セラ", "赛拉", "女性角色"),
                    term("upsert", "セラ王女", "赛拉公主", ""),
                ],
                &[],
            )),
            1 => {
                assert_eq!(round_of(user), "entry", "没有种子且不足两轮时重新采样");
                assert!(
                    user.contains("ヴァレン家の者だ。") && !user.contains("「セラ、おはよう」"),
                    "第二次采样取到的是另一段原文：\n{user}"
                );
                Ok(response(&[], &[]))
            }
            2 => {
                assert_eq!(round_of(user), "relation");
                Ok(response(&[term("delete", "セラ王女", "", "")], &[]))
            }
            _ => unreachable!("循环应当已经结束"),
        });
        let params = JsonlWindowParams {
            glossary_sample_regions: 1,
            glossary_region_chars: 20,
            ..JsonlWindowParams::default()
        };
        let mut sink = RecordingSink::default();

        let state = extract_glossary(
            &completer,
            &corpus,
            GlossaryState::default(),
            "fp",
            &params,
            "中文",
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect("extract");

        assert_eq!(
            state.completed_rounds, 2,
            "第一轮没有种子，但至少要跑满两轮"
        );
        assert_eq!(
            state.entries,
            vec![GlossaryEntry::new("セラ", "赛拉", "女性角色")]
        );
        assert_eq!(completer.call_count(), 3, "两次采样 + 一次关系裁决");
        assert_eq!(sink.saves.len(), 3, "两轮各一次，裁决改动条目后一次");
    }

    #[tokio::test]
    async fn continues_an_existing_ledger_and_respects_the_round_budget() {
        let corpus = corpus();
        let completer = FakeCompleter::with(|_, _, user| {
            assert_eq!(round_of(user), "seed", "已有未消耗种子时直接进入种子轮");
            Ok(response(
                &[term("upsert", "セラ", "赛拉", "女性角色")],
                &[("还要再查", &["セラ"])],
            ))
        });
        let mut state = GlossaryState {
            completed_rounds: 3,
            ..GlossaryState::default()
        };
        state.push_seeds(3, vec![Seed::new("上次的种子", vec!["セラ".into()])]);
        let mut sink = RecordingSink::default();

        let state = extract_glossary(
            &completer,
            &corpus,
            state,
            "fp",
            &JsonlWindowParams::default(),
            "中文",
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect("extract");

        assert_eq!(state.completed_rounds, 4, "默认最多 4 轮");
        assert_eq!(completer.call_count(), 1, "只剩一轮预算，只发出一次请求");
        assert!(state.seeds[&3][0].consumed, "上次的种子已消耗");
        assert_eq!(
            state.seeds[&4][0].pattern, "还要再查",
            "第 4 轮的新种子记在账本里，留给下次续跑"
        );
        assert_eq!(
            state.entries,
            vec![GlossaryEntry::new("セラ", "赛拉", "女性角色")]
        );
        assert_eq!(sink.saves.len(), 1);
    }

    #[tokio::test]
    async fn cancelled_or_empty_corpus_runs_make_no_requests() {
        let completer = FakeCompleter::echo();
        let token = CancellationToken::new();
        token.cancel();
        let mut sink = RecordingSink::default();
        let state = extract_glossary(
            &completer,
            &corpus(),
            GlossaryState::default(),
            "fp",
            &JsonlWindowParams::default(),
            "中文",
            &token,
            &mut sink,
        )
        .await
        .expect("cancel is not an error");
        assert_eq!(completer.call_count(), 0);
        assert_eq!(state.completed_rounds, 0);
        assert_eq!(state.source_fp, "fp");
        assert_eq!(sink.saves.len(), 1, "指纹更新过，仍然落库");

        let empty = Corpus::from_texts(vec![vec![]]);
        let mut sink = RecordingSink::default();
        extract_glossary(
            &completer,
            &empty,
            GlossaryState::default(),
            "fp",
            &JsonlWindowParams::default(),
            "中文",
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect("empty corpus");
        assert_eq!(completer.call_count(), 0, "没有语料就没有东西可提取");
        assert_eq!(sink.saves.len(), 1);
    }

    #[tokio::test]
    async fn transport_failure_propagates_after_saving_the_ledger() {
        let completer =
            FakeCompleter::with(|_, _, _| Err(CompleteError::Transport("status=401".into())));
        let mut sink = RecordingSink::default();

        let err = extract_glossary(
            &completer,
            &corpus(),
            GlossaryState::default(),
            "fp",
            &JsonlWindowParams::default(),
            "中文",
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect_err("transport failure must abort");

        assert!(matches!(err, AppError::Internal(_)), "got {err:?}");
        assert!(crate::test_support::internal_message(&err).contains("status=401"));
        assert_eq!(sink.saves.len(), 1, "中止前先保存账本");
    }

    #[tokio::test]
    async fn unparseable_replies_are_retried_once_and_do_not_consume_seeds() {
        let corpus = corpus();
        let completer = FakeCompleter::with(|call, _, _| {
            if call == 0 {
                Ok(response(&[], &[("待调查的线索", &["セラ"])]))
            } else {
                Ok("这不是 JSON".into())
            }
        });
        let params = JsonlWindowParams {
            glossary_max_rounds: 3,
            ..JsonlWindowParams::default()
        };
        let mut sink = RecordingSink::default();

        let state = extract_glossary(
            &completer,
            &corpus,
            GlossaryState::default(),
            "fp",
            &params,
            "中文",
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect("invalid replies are not errors");

        assert_eq!(
            completer.call_count(),
            5,
            "第一轮 1 次；之后每轮解析失败重试一次，各 2 次"
        );
        assert_eq!(state.completed_rounds, 3, "轮数用尽为止");
        assert!(state.has_unconsumed_seeds(), "没有可用回复时种子保持未消耗");
        assert!(state.entries.is_empty());
    }

    #[tokio::test]
    async fn entry_count_is_capped_by_glossary_max_entries() {
        let corpus = corpus();
        let completer = FakeCompleter::with(|_, _, user| {
            assert_eq!(round_of(user), "entry");
            Ok(response(
                &[
                    term("upsert", "セラ", "赛拉", ""),
                    term("upsert", "ヴァレン", "瓦伦", ""),
                    term("upsert", "王女", "公主", ""),
                ],
                &[],
            ))
        });
        let params = JsonlWindowParams {
            glossary_max_entries: 2,
            glossary_max_rounds: 1,
            ..JsonlWindowParams::default()
        };
        let mut sink = RecordingSink::default();

        let state = extract_glossary(
            &completer,
            &corpus,
            GlossaryState::default(),
            "fp",
            &params,
            "中文",
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect("extract");

        assert_eq!(state.entries.len(), 2, "超出上限的条目被截掉");
        assert_eq!(sink.saves.len(), 2, "轮次一次，截断后一次");
        assert_eq!(sink.saves[1].entries.len(), 2, "落库的是截断后的结果");
    }
}
