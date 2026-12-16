//! `jsonl_window` 流水线：按窗口切块的并发直译 + 固定轮次的术语提取。
//!
//! 设计参考 LinguaGacha 的批量翻译思路，按行为规格重写，提示词为本项目自拟。
//! 与 `bootstrap_qa`（按 section 串行翻译 + 规则 QA/Repair）的根本区别：全书先切块，各块只带少量原文参考、
//! 彼此独立，所以可以全书并发直译；失败只针对「内容无效」做有限收敛，没有 QA 与修复轮。
//!
//! # 一次运行的阶段
//! 1. **投影**（[`state`]）：待译章节经前向契约转成块/脚注粒度的条目，并与私有状态对齐——
//!    `(键, 原文)` 未变的条目保留译文，其余重新排队。没有可译条目的章节立即以空译文收尾。
//! 2. **术语**（[`glossary`]）：面向全书原文做固定轮次的提取（账本逐轮落库、可续跑），
//!    与用户术语合并后编译成匹配器；每个块只激活自己原文里字面命中的术语。
//! 3. **翻译**（[`planner`] / [`runner`]）：按 token 预算切块、分波并发，每波结束提交一次。
//! 4. **收尾**：全部译完的章节经后向契约落库并回收私有状态；全部完成才把任务标为 `done`。
//!
//! # 结局语义
//! - 全部译完：任务标为 `done`。
//! - 仍有未译条目（重试预算用尽），或某章的译文过不了后向契约：返回 `Err`，任务 `failed`；
//!   已完成的条目已在各波提交，下次启动只补剩余部分。
//! - 被取消：提交已完成部分后返回 `Ok`，不把任务标为 `done`。
//!
//! # 私有状态（`pipeline_states`）
//! - 章节域 `items`：块/脚注粒度的进度，章节收尾后删除。
//! - 全书域 `glossary`：术语提取结果与种子账本，原文指纹不变时复用。
//!
//! # 任务上的表现
//! # 任务上的表现
//! - 阶段（`report_job_stage`，任务状态保持通用的 `running`）：进入术语提取时标为 `glossary`，进入翻译时标为 `translating`。
//! - 进度：术语阶段按轮上报（`round`），翻译阶段按块上报（`block`，脚注也计入）。
//! - 流水线动作 `glossary`（`actions()`）只跑术语提取，在术语阶段结束后返回，由 worker 标为 `done`。
//! - 术语表是流水线能力（`glossary()`）：用户术语存在 novel 域状态 `glossary_user`，可增删改；
//!   提取结果留在 `glossary` 状态，只读。合并时用户术语优先。

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::Arc;

use async_trait::async_trait;
use common::constants::{chapter_status, premium_job_stage};
use common::entities::chapters;
use common::error::{AppError, AppResult};
use sea_orm::DatabaseConnection;
use sha2::{Digest, Sha256};
use tracing::Instrument;

use crate::contract::{
    ChapterTranslationOutput, load_pending_story_chapters, load_story_chapters, mark_job_done,
    persist_chapter_translation, report_job_progress, report_job_stage,
};
use crate::pipeline::{
    GlossaryEditor, LlmSlot, PipelineAction, PipelineRunContext, TranslationPipeline,
};
use crate::pipelines::jsonl_window::glossary::evidence::Corpus;
use crate::pipelines::jsonl_window::glossary::extract::{
    GlossarySink, extract_glossary, is_extraction_finished,
};
use crate::pipelines::jsonl_window::glossary::{
    CompiledGlossary, GlossaryEntry, GlossaryState, JsonlWindowGlossary, load_user_entries,
    merge_runtime,
};
use crate::pipelines::jsonl_window::params::JsonlWindowParams;
use crate::pipelines::jsonl_window::planner::{Chunk, ItemMetric, measure_chapter, plan};
use crate::pipelines::jsonl_window::runner::{Completer, ParamCompleter, PromptTemplates, WaveSink, run_waves};
use crate::pipelines::jsonl_window::state::{
    ChapterRun, ItemKey, PIPELINE_NAME, STATE_KEY_GLOSSARY, clear_chapter_states,
    delete_chapter_items, load_chapter_items, load_glossary_state, prune_stale_chapter_states,
    save_chapter_items, save_novel_state,
};

/// 流水线动作：只跑术语提取，不翻译。
pub const ACTION_GLOSSARY: &str = "glossary";
use crate::pipelines::jsonl_window::token_count::build_token_counter;

pub mod decoder;
pub mod glossary;
pub mod params;
pub mod planner;
pub mod prompt;
pub mod runner;
pub mod state;
pub mod token_count;

/// 术语提取阶段上报进度用的单位：`已完成轮次 / 最大轮次`。
const PROGRESS_UNIT_ROUND: &str = "round";

/// 窗口切块并发直译流水线（注册名 `"jsonl_window"`）。
pub struct JsonlWindowPipeline;

#[async_trait]
impl TranslationPipeline for JsonlWindowPipeline {
    fn name(&self) -> &'static str {
        PIPELINE_NAME
    }

    fn description(&self) -> &'static str {
        "窗口切块并发直译：全书按 token 预算切块并发翻译，失败块对半重试；翻译前做固定轮次的术语提取"
    }

    fn llm_slots(&self) -> Vec<LlmSlot> {
        vec![LlmSlot::TRANSLATE, LlmSlot::GLOSSARY]
    }

    async fn run(&self, ctx: &PipelineRunContext) -> AppResult<()> {
        let span = tracing::info_span!(
            "task",
            task_id = %ctx.job_id,
            pipeline = self.name()
        );
        let overlay = JsonlWindowParams::from_value(&ctx.options.params)?.extra_param_overlay();
        let translate_client = ParamCompleter::new(ctx.llm.client(&LlmSlot::TRANSLATE)?, overlay.clone());
        let glossary_client = ParamCompleter::new(ctx.llm.client(&LlmSlot::GLOSSARY)?, overlay);
        execute(
            ctx,
            &translate_client,
            &glossary_client,
            true,
            true,
            false,
        )
            .instrument(span)
            .await
    }

    fn actions(&self) -> Vec<PipelineAction> {
        vec![PipelineAction {
            key: ACTION_GLOSSARY,
            label: "提取术语",
            description: "只跑术语提取，不翻译",
        }]
    }

    async fn run_action(&self, ctx: &PipelineRunContext, key: &str) -> AppResult<()> {
        if key != ACTION_GLOSSARY {
            return Err(AppError::BadRequest(format!("unknown_action: {key}")));
        }
        let span = tracing::info_span!(
            "jsonl_window_glossary",
            pipeline = self.name()
        );
        let overlay = JsonlWindowParams::from_value(&ctx.options.params)?.extra_param_overlay();
        let glossary = ParamCompleter::new(ctx.llm.client(&LlmSlot::GLOSSARY)?, overlay);
        execute(ctx, &glossary, &glossary, false, true, true)
            .instrument(span)
            .await
    }

    fn glossary(&self) -> Option<&dyn GlossaryEditor> {
        Some(&JsonlWindowGlossary)
    }

    async fn clear_translation_state(
        &self,
        db: &DatabaseConnection,
        novel_id: &str,
    ) -> AppResult<()> {
        // 只清章节域的翻译进度；全书域术语是预分析产物，重译时继续用
        clear_chapter_states(db, novel_id).await.map(|_| ())
    }
}

/// 一次完整运行。`translate` 与 `glossary` 两个 completer 单独传入，测试里可以换成不联网的桩。
///
/// - `translate = false`：只跑术语提取（流水线动作 `glossary`），术语阶段结束后返回。
/// - `stop_after_glossary = true`：术语阶段结束后返回且不把任务标为 `done`（动作由 worker 收尾）。
pub(crate) async fn execute(
    ctx: &PipelineRunContext,
    translate_client: &dyn Completer,
    glossary_client: &dyn Completer,
    translate: bool,
    glossary: bool,
    stop_after_glossary: bool,
) -> AppResult<()> {
    let params = JsonlWindowParams::from_value(&ctx.options.params)?;
    let target_language = params
        .target_language
        .clone()
        .unwrap_or_else(|| ctx.config.translation_target_language.clone());
    let db = &ctx.db;

    // 1. 投影：待译章节 + 已有的私有状态。取消检查放在所有写入之前：已经取消的运行不落任何东西
    let pending = load_pending_story_chapters(db, &ctx.novel_id, PIPELINE_NAME).await?;
    if ctx.cancel.is_cancelled() {
        tracing::info!("jsonl_window: cancelled before any request");
        return Ok(());
    }
    prune_stale_chapter_states(db, &ctx.novel_id, &chapter_ids(&pending)).await?;
    let selected = select_chapters(pending, ctx.options.target_chapters.as_deref());
    let mut runs = project_runs(db, &ctx.novel_id, &selected).await?;
    report_progress(db, &ctx.job_id, &runs).await?;

    // 2. 术语。只跑术语提取的动作到这里为止，不改任何章节
    report_job_stage(db, &ctx.job_id, premium_job_stage::GLOSSARY).await?;
    let glossary = if glossary {
        build_glossary(ctx, glossary_client, &params, &target_language, &runs).await?
    } else {
        CompiledGlossary::compile(&[])
    };
    if ctx.cancel.is_cancelled() {
        tracing::info!("jsonl_window: cancelled after glossary, exit");
        return Ok(());
    }
    // 只提取术语的动作到此为止：不翻任何章节，任务留给后续的翻译
    if stop_after_glossary {
        tracing::info!("jsonl_window: stopping after the glossary rounds");
        return Ok(());
    }
    if !translate {
        mark_job_done(db, &ctx.novel_id, &ctx.job_id).await?;
        return Ok(());
    }

    // 3. 翻译（任务推进到翻译阶段；术语阶段的进度以轮计，这里换回块）
    report_job_stage(db, &ctx.job_id, premium_job_stage::TRANSLATING).await?;
    finalize_empty_chapters(db, &ctx.novel_id, &mut runs).await?;
    report_progress(db, &ctx.job_id, &runs).await?;
    let runs = Arc::new(runs);
    let queue = plan_chunks(Arc::clone(&runs), &params).await?;
    let templates = PromptTemplates::new(&params, &target_language);
    let mut sink = DbWaveSink::new(db, &ctx.novel_id, &ctx.job_id);
    let mut runs = Arc::unwrap_or_clone(runs);
    let outcome = run_waves(
        &mut runs,
        queue,
        translate_client,
        &templates,
        &glossary,
        &ctx.cancel,
        &mut sink,
    )
    .await?;
    tracing::info!(
        requests = outcome.stats.requests,
        invalid_responses = outcome.stats.invalid_responses,
        waves = outcome.stats.waves,
        "jsonl_window: translation finished"
    );
    // 续跑时可能全部条目早已译出（队列为空、没有波次）：提交一次，把这类章节收尾
    if outcome.stats.waves == 0 && !outcome.cancelled && !ctx.cancel.is_cancelled() {
        sink.on_wave_done(&runs).await?;
    }

    // 4. 结局
    if outcome.cancelled || ctx.cancel.is_cancelled() {
        tracing::info!("jsonl_window: cancelled, progress committed");
        return Ok(());
    }
    if !sink.unfinalizable.is_empty() {
        tracing::error!(
            chapters = ?sink.unfinalizable,
            "jsonl_window: translated chapters rejected by the output contract"
        );
        return Err(AppError::Internal(anyhow::anyhow!(
            "jsonl_window: output of {} chapter(s) rejected by the contract",
            sink.unfinalizable.len()
        )));
    }
    let leftover: Vec<String> = runs
        .iter()
        .filter(|run| !run.is_complete())
        .map(|run| format!("{} ({} left)", run.chapter.id, run.pending_indexes().len()))
        .collect();
    if !leftover.is_empty() {
        tracing::error!(
            chapters = ?leftover,
            "jsonl_window: items remain untranslated after retries"
        );
        return Err(AppError::Internal(anyhow::anyhow!(
            "jsonl_window: {} chapter(s) still have untranslated items",
            leftover.len()
        )));
    }
    mark_job_done(db, &ctx.novel_id, &ctx.job_id).await?;
    Ok(())
}

fn chapter_ids(chapters: &[chapters::Model]) -> Vec<String> {
    chapters.iter().map(|chapter| chapter.id.clone()).collect()
}

/// `target_chapters` 为 0-based 的 `chapter_idx`；`None` 表示全部待译章节。
fn select_chapters(
    pending: Vec<chapters::Model>,
    target_chapters: Option<&[usize]>,
) -> Vec<chapters::Model> {
    match target_chapters {
        None => pending,
        Some(allowed) => pending
            .into_iter()
            .filter(|chapter| {
                usize::try_from(chapter.chapter_idx)
                    .ok()
                    .is_some_and(|index| allowed.contains(&index))
            })
            .collect(),
    }
}

/// 投影选中的章节，并用已存状态恢复进度。
async fn project_runs(
    db: &DatabaseConnection,
    novel_id: &str,
    selected: &[chapters::Model],
) -> AppResult<Vec<ChapterRun>> {
    let mut runs = Vec::with_capacity(selected.len());
    for chapter in selected {
        let mut run = ChapterRun::project(chapter)?;
        if let Some(stored) = load_chapter_items(db, novel_id, &chapter.id).await {
            run.reconcile(&stored);
        }
        runs.push(run);
    }
    Ok(runs)
}

/// 没有可译条目的章节不需要请求，直接以空译文收尾，并从本次运行里移出。
async fn finalize_empty_chapters(
    db: &DatabaseConnection,
    novel_id: &str,
    runs: &mut Vec<ChapterRun>,
) -> AppResult<()> {
    let mut empties: Vec<ChapterRun> = Vec::new();
    runs.retain(|run| {
        if run.items.is_empty() {
            empties.push(run.clone());
            false
        } else {
            true
        }
    });
    for run in &empties {
        let output = ChapterTranslationOutput::from_one_to_one(
            PIPELINE_NAME,
            None,
            BTreeMap::new(),
            BTreeMap::new(),
        );
        persist_chapter_translation(
            db,
            &run.chapter.id,
            &run.doc,
            output,
            chapter_status::TRANSLATED,
        )
        .await?;
        delete_chapter_items(db, novel_id, &run.chapter.id).await?;
        tracing::info!(chapter_id = %run.chapter.id, "jsonl_window: chapter has nothing to translate");
    }
    Ok(())
}

async fn report_progress(
    db: &DatabaseConnection,
    job_id: &str,
    runs: &[ChapterRun],
) -> AppResult<()> {
    let (done, total) = progress_of(runs);
    report_job_progress(
        db,
        job_id,
        i64::try_from(done).unwrap_or(i64::MAX),
        i64::try_from(total).unwrap_or(i64::MAX),
        "block",
    )
    .await
}

/// `(已译条目数, 条目总数)`；脚注条目也计入，单位统一为 block。
fn progress_of(runs: &[ChapterRun]) -> (usize, usize) {
    runs.iter().fold((0, 0), |(done, total), run| {
        (done + run.translated_count(), total + run.items.len())
    })
}

/// 组装运行时术语：用户约束 ∪ 提取结果。提取结果在原文指纹不变且已跑完时直接复用。
async fn build_glossary(
    ctx: &PipelineRunContext,
    completer: &dyn Completer,
    params: &JsonlWindowParams,
    target_language: &str,
    selected: &[ChapterRun],
) -> AppResult<CompiledGlossary> {
    let db = &ctx.db;
    let user_entries = load_user_entries(db, &ctx.novel_id).await?;
    let mut extracted: Vec<GlossaryEntry> = Vec::new();

    if params.glossary_extract {
        // 语料面向全书（含已译/跳过的章节）：术语是否统一取决于整本书
        let all = load_story_chapters(db, &ctx.novel_id).await?;
        let others: Vec<ChapterRun> = all
            .iter()
            .filter(|chapter| !selected.iter().any(|run| run.chapter.id == chapter.id))
            .map(ChapterRun::project)
            .collect::<AppResult<_>>()?;
        let mut ordered: Vec<&ChapterRun> = Vec::with_capacity(all.len());
        for chapter in &all {
            let Some(run) = selected
                .iter()
                .chain(others.iter())
                .find(|run| run.chapter.id == chapter.id)
            else {
                return Err(AppError::Internal(anyhow::anyhow!(
                    "jsonl_window: chapter {} is missing after projection",
                    chapter.id
                )));
            };
            ordered.push(run);
        }
        let source_fp = corpus_fingerprint(&ordered);

        let stored = load_glossary_state(db, &ctx.novel_id).await;
        let up_to_date = stored
            .as_ref()
            .is_some_and(|state| state.source_fp == source_fp);
        let resume = match stored.as_ref() {
            Some(state) if up_to_date && !params.glossary_force => {
                if is_extraction_finished(state, params.glossary_max_rounds) {
                    extracted.clone_from(&state.entries);
                    None
                } else {
                    Some(true)
                }
            }
            _ => Some(false),
        };
        if let Some(continue_ledger) = resume {
            // 原文变过（或被强制）时从零开始；否则接着上次的账本继续
            let state = match (stored, continue_ledger) {
                (Some(state), true) => state,
                _ => GlossaryState::default(),
            };
            let corpus = Corpus::from_texts(
                ordered
                    .iter()
                    .map(|run| run.plain.iter().map(String::as_str).collect())
                    .collect(),
            );
            let mut sink = DbGlossarySink {
                db,
                novel_id: &ctx.novel_id,
                job_id: &ctx.job_id,
                max_rounds: params.glossary_max_rounds,
            };
            let state = extract_glossary(
                completer,
                &corpus,
                state,
                &source_fp,
                params,
                target_language,
                &ctx.cancel,
                &mut sink,
            )
            .await?;
            extracted = state.entries;
        }
    }

    Ok(CompiledGlossary::compile(&merge_runtime(
        user_entries,
        &extracted,
    )))
}

/// 全书原文指纹：按章节顺序叠加各章的条目指纹，与章节 id 无关。
fn corpus_fingerprint(runs: &[&ChapterRun]) -> String {
    let mut hasher = Sha256::new();
    for run in runs {
        hasher.update(run.src_fp.as_bytes());
        hasher.update(b"\n");
    }
    hex::encode(hasher.finalize())
}

/// 计量待译条目并装块。分词与全书扫描是 CPU 密集的，放到阻塞线程池里。
async fn plan_chunks(
    runs: Arc<Vec<ChapterRun>>,
    params: &JsonlWindowParams,
) -> AppResult<VecDeque<Chunk>> {
    let (limit, preceding, following) = (
        params.input_token_limit,
        params.preceding_context_items,
        params.following_context_items,
    );
    let token_counter = params.token_counter.clone();
    let chunks = tokio::task::spawn_blocking(move || {
        let counter = build_token_counter(&token_counter);
        let metrics: Vec<ItemMetric> = runs
            .iter()
            .enumerate()
            .flat_map(|(chapter_index, run)| measure_chapter(run, chapter_index, counter.as_ref()))
            .collect();
        let counts: Vec<usize> = runs.iter().map(|run| run.items.len()).collect();
        plan(&metrics, &counts, limit, preceding, following)
    })
    .await
    .map_err(|err| {
        AppError::Internal(anyhow::anyhow!(
            "jsonl_window: chunk planning failed: {err}"
        ))
    })?;
    tracing::info!(chunks = chunks.len(), "jsonl_window: chunks planned");
    Ok(chunks.into())
}

/// 每波结束后的提交：保存未完成章节的进度、收尾已完成的章节、上报进度。
struct DbWaveSink<'a> {
    db: &'a DatabaseConnection,
    novel_id: &'a str,
    job_id: &'a str,
    /// 本次运行里已经处理过收尾的章节（含收尾失败的），避免每波重复落库。
    settled: HashSet<String>,
    /// 译文齐全、却过不了后向契约校验的章节。保留进度，不拖累其他章节。
    unfinalizable: Vec<String>,
}

impl<'a> DbWaveSink<'a> {
    fn new(db: &'a DatabaseConnection, novel_id: &'a str, job_id: &'a str) -> Self {
        Self {
            db,
            novel_id,
            job_id,
            settled: HashSet::new(),
            unfinalizable: Vec::new(),
        }
    }
}

#[async_trait]
impl WaveSink for DbWaveSink<'_> {
    /// 每个请求返回就上报一次进度：一波有几十个块，按波上报前端会长时间不动
    async fn on_item_done(&mut self, chapters: &[ChapterRun]) -> AppResult<()> {
        report_progress(self.db, self.job_id, chapters).await
    }

    async fn on_wave_done(&mut self, chapters: &[ChapterRun]) -> AppResult<()> {
        for run in chapters {
            if !run.is_complete() {
                save_chapter_items(self.db, self.novel_id, &run.chapter.id, &run.to_state())
                    .await?;
                continue;
            }
            if !self.settled.insert(run.chapter.id.clone()) {
                continue;
            }
            if let Err(err) = finalize_chapter(self.db, self.novel_id, run).await {
                tracing::error!(
                    chapter_id = %run.chapter.id,
                    error = ?err,
                    "jsonl_window: translated chapter rejected by the output contract"
                );
                // 译文留在私有状态里：下次运行不重新请求，直接重试落库
                save_chapter_items(self.db, self.novel_id, &run.chapter.id, &run.to_state())
                    .await?;
                self.unfinalizable.push(run.chapter.id.clone());
            }
        }
        report_progress(self.db, self.job_id, chapters).await
    }
}

/// 章节收尾：块与脚注的译文经后向契约落库为 `translated`，然后回收章节域状态。
async fn finalize_chapter(
    db: &DatabaseConnection,
    novel_id: &str,
    run: &ChapterRun,
) -> AppResult<()> {
    let mut blocks = BTreeMap::new();
    let mut footnotes = BTreeMap::new();
    for item in &run.items {
        match &item.k {
            ItemKey::Block(idx) => {
                blocks.insert(*idx, item.dst.clone());
            }
            ItemKey::Footnote(fn_id) => {
                footnotes.insert(fn_id.clone(), item.dst.clone());
            }
        }
    }
    let output = ChapterTranslationOutput::from_one_to_one(PIPELINE_NAME, None, blocks, footnotes);
    persist_chapter_translation(
        db,
        &run.chapter.id,
        &run.doc,
        output,
        chapter_status::TRANSLATED,
    )
    .await?;
    delete_chapter_items(db, novel_id, &run.chapter.id).await
}

/// 术语提取的逐轮回调：把账本写到全书域状态，并把轮次进度报到任务上。
struct DbGlossarySink<'a> {
    db: &'a DatabaseConnection,
    novel_id: &'a str,
    job_id: &'a str,
    max_rounds: u32,
}

#[async_trait]
impl GlossarySink for DbGlossarySink<'_> {
    async fn save(&mut self, state: &GlossaryState) -> AppResult<()> {
        save_novel_state(self.db, self.novel_id, STATE_KEY_GLOSSARY, state).await?;
        report_job_progress(
            self.db,
            self.job_id,
            i64::from(state.completed_rounds),
            i64::from(self.max_rounds),
            PROGRESS_UNIT_ROUND,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::PipelineRunOptions;
    use crate::pipelines::jsonl_window::glossary::Seed;
    use crate::pipelines::jsonl_window::runner::CompleteError;
    use crate::pipelines::jsonl_window::runner::test_support::{
        FakeCompleter, echo_response, parse_request,
    };
    use crate::pipelines::jsonl_window::state::{
        ChapterItems, ItemState, ItemStatus, STATE_VERSION, load_novel_state,
    };
    use crate::test_support::{
        dummy_llm_and_config, insert_chapter, insert_novel, insert_premium_job, setup_test_db, uid,
    };
    use common::constants::{chapter_kind, chapter_status, premium_job_status};
    use crate::pipeline::{GLOSSARY_ORIGIN_PIPELINE, GlossaryTerm};
    use common::doc_ir::strip_micro_markup;
    use common::entities::chapter_translations;
    use common::doc_ir::{
        ChapterDocument, ChapterKind, DOC_IR_SCHEMA_VERSION, DocBlock, IllustrationLayout,
        SceneBreakStyle,
    };
    use common::entities::{
        chapter_sections, chapters, pipeline_states, translation_jobs,
    };
    use sea_orm::{
        ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect,
    };
    use tokio_util::sync::CancellationToken;

    /// 术语提取每一轮的固定回复：一条确实出现在测试语料里的术语，不再派生种子。
    const GLOSSARY_REPLY: &str = r#"{"terms":[{"op":"upsert","src":"セラ","dst":"赛拉","info":"女性角色","case_sensitive":false}],"seeds":[]}"#;

    /// 一个只会说固定术语的模型桩；翻译请求交给 `translate` 处理。
    fn completer_with(
        translate: impl Fn(&str) -> Result<String, CompleteError> + Send + 'static,
    ) -> FakeCompleter {
        FakeCompleter::with(move |_, _, user| {
            if user.contains("```jsonline") {
                translate(user)
            } else {
                Ok(GLOSSARY_REPLY.into())
            }
        })
    }

    fn echo_completer() -> FakeCompleter {
        completer_with(|user| Ok(echo_response(user)))
    }

    fn counts(completer: &FakeCompleter) -> (usize, usize) {
        let calls = completer.calls.lock().expect("calls lock");
        let translations = calls
            .iter()
            .filter(|(_, user)| user.contains("```jsonline"))
            .count();
        (translations, calls.len() - translations)
    }

    fn translation_prompts(completer: &FakeCompleter) -> Vec<String> {
        completer
            .calls
            .lock()
            .expect("calls lock")
            .iter()
            .filter(|(_, user)| user.contains("```jsonline"))
            .map(|(_, user)| user.clone())
            .collect()
    }

    struct Harness {
        db: DatabaseConnection,
        novel_id: String,
        job_id: String,
        config: Arc<common::config::Config>,
        llm: Arc<crate::llm_client::LlmClient>,
    }

    impl Harness {
        async fn new() -> Self {
            let db = setup_test_db().await;
            let novel_id = uid("n");
            let job_id = uid("j");
            insert_novel(&db, &novel_id).await;
            insert_premium_job(
                &db,
                &job_id,
                &novel_id,
                PIPELINE_NAME,
                premium_job_status::RUNNING,
            )
            .await;
            let (llm, config) = dummy_llm_and_config();
            Self {
                db,
                novel_id,
                job_id,
                config,
                llm,
            }
        }

        fn ctx(
            &self,
            cancel: CancellationToken,
            options: PipelineRunOptions,
        ) -> PipelineRunContext {
            PipelineRunContext {
                db: self.db.clone(),
                config: Arc::clone(&self.config),
                llm: crate::pipeline::LlmSlots::uniform(Arc::clone(&self.llm)),
                novel_id: self.novel_id.clone(),
                job_id: self.job_id.clone(),
                options,
                cancel,
            }
        }

        /// 插一条章节行（`kind` 取 `chapter_kind` 里的常量）。
        async fn chapter(
            &self,
            id: &str,
            idx: i64,
            kind: &str,
            status: &str,
            doc: &ChapterDocument,
        ) {
            insert_chapter(&self.db, &self.novel_id, id, idx, kind, doc).await;
            if !status.is_empty() {
                crate::test_support::insert_translation(
                    &self.db,
                    id,
                    PIPELINE_NAME,
                    "",
                    status,
                ).await;
            }
        }

        /// 插一条 story 章节。
        async fn story(&self, id: &str, idx: i64, status: &str, doc: &ChapterDocument) {
            self.chapter(id, idx, chapter_kind::STORY, status, doc)
                .await;
        }

        async fn chapter_row(&self, id: &str) -> chapters::Model {
            chapters::Entity::find_by_id(id)
                .one(&self.db)
                .await
                .expect("query chapter")
                .expect("chapter exists")
        }

        /// 本流水线对某章的译文行。
        async fn translation_row(&self, id: &str) -> chapter_translations::Model {
            crate::contract::load_chapter_translation(&self.db, id, PIPELINE_NAME)
                .await
                .expect("query translation")
                .expect("translation exists")
        }

        async fn job_row(&self) -> translation_jobs::Model {
            translation_jobs::Entity::find_by_id(&self.job_id)
                .one(&self.db)
                .await
                .expect("query job")
                .expect("job exists")
        }

        async fn state_rows(&self) -> Vec<(String, String, String)> {
            let mut rows: Vec<(String, String, String)> = pipeline_states::Entity::find()
                .filter(pipeline_states::Column::NovelId.eq(&self.novel_id))
                .filter(pipeline_states::Column::PipelineName.eq(PIPELINE_NAME))
                .select_only()
                .column(pipeline_states::Column::ScopeType)
                .column(pipeline_states::Column::ScopeId)
                .column(pipeline_states::Column::StateKey)
                .into_tuple::<(String, String, String)>()
                .all(&self.db)
                .await
                .expect("query pipeline states");
            rows.sort();
            rows
        }

        async fn section_count(&self) -> u64 {
            chapter_sections::Entity::find()
                .filter(chapter_sections::Column::NovelId.eq(&self.novel_id))
                .count(&self.db)
                .await
                .expect("count sections")
        }

        async fn items(&self, chapter_id: &str) -> Option<ChapterItems> {
            load_chapter_items(&self.db, &self.novel_id, chapter_id).await
        }
    }

    fn options(params: serde_json::Value) -> PipelineRunOptions {
        PipelineRunOptions {
            params,
            ..PipelineRunOptions::default()
        }
    }

    /// 默认参数 + 固定的目标语言名，便于断言提示词。
    fn params_json(overrides: serde_json::Value) -> serde_json::Value {
        let mut params = serde_json::json!({ "target_language": "中文" });
        if let (Some(base), Some(extra)) = (params.as_object_mut(), overrides.as_object()) {
            for (key, value) in extra {
                base.insert(key.clone(), value.clone());
            }
        }
        params
    }

    fn doc(blocks: Vec<DocBlock>, footnotes: BTreeMap<String, String>) -> ChapterDocument {
        ChapterDocument::new(ChapterKind::Story, blocks, footnotes)
    }

    fn paragraph(idx: u32, text: &str) -> DocBlock {
        DocBlock::Paragraph {
            idx,
            text: text.into(),
            quote_group: None,
        }
    }

    /// 标题、带强调的段落、带脚注引用的对白，外加一条脚注。
    fn rich_doc() -> ChapterDocument {
        doc(
            vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "第一章".into(),
                },
                paragraph(1, "<em>セラ</em>は笑った。"),
                paragraph(2, "「おはよう」<sup data-fn=\"fn1\">1</sup>"),
            ],
            BTreeMap::from([("fn1".to_owned(), "脚注原文".to_owned())]),
        )
    }

    fn illustration_doc() -> ChapterDocument {
        ChapterDocument::new(
            ChapterKind::Illustration,
            vec![DocBlock::Illustration {
                idx: 0,
                asset: "fig.jpg".into(),
                width: None,
                height: None,
                layout: IllustrationLayout::FullPage,
                caption: None,
            }],
            BTreeMap::new(),
        )
    }

    async fn output_of(harness: &Harness, chapter_id: &str) -> ChapterTranslationOutput {
            serde_json::from_str(&harness.translation_row(chapter_id).await.translation_doc_json)
            .expect("parse translation_doc_json")
    }

    #[tokio::test]
    async fn translates_every_block_and_persists_through_the_contract() {
        let harness = Harness::new().await;
        let (c_rich, c_plain, c_done, c_illus, c_empty) =
            (uid("ch"), uid("ch"), uid("ch"), uid("ch"), uid("ch"));
        harness
            .story(&c_rich, 0, chapter_status::NO_TRANSLATE, &rich_doc())
            .await;
        harness
            .story(
                &c_plain,
                1,
                chapter_status::NO_TRANSLATE,
                &doc(
                    vec![
                        paragraph(0, "セラは王女である。"),
                        paragraph(1, "関係のない文。"),
                    ],
                    BTreeMap::new(),
                ),
            )
            .await;
        // 已译 / 已跳过的章节不属于本次运行
        harness
            .story(&c_done, 2, chapter_status::TRANSLATED, &rich_doc())
            .await;
        harness
            .chapter(
                &c_illus,
                3,
                chapter_kind::ILLUSTRATION,
                "",
                &illustration_doc(),
            )
            .await;
        // 只有一个场景分隔：没有可译条目
        harness
            .story(
                &c_empty,
                4,
                chapter_status::NO_TRANSLATE,
                &doc(
                    vec![DocBlock::SceneBreak {
                        idx: 0,
                        style: SceneBreakStyle::Ornament,
                    }],
                    BTreeMap::new(),
                ),
            )
            .await;
        let completer = echo_completer();

        execute(
            &harness.ctx(
                CancellationToken::new(),
                options(params_json(serde_json::json!({}))),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect("run");

        // 块与脚注一一对应，pipeline_name 标记来源
        let rich = output_of(&harness, &c_rich).await;
        assert_eq!(rich.pipeline_name, PIPELINE_NAME);
        assert_eq!(rich.schema_version, DOC_IR_SCHEMA_VERSION);
        assert_eq!(
            rich.spans,
            vec![
                crate::contract::TranslationSpan {
                    start_block: 0,
                    end_block: 0,
                    outputs: vec!["译｜第一章".into()]
                },
                crate::contract::TranslationSpan {
                    start_block: 1,
                    end_block: 1,
                    outputs: vec!["译｜セラは笑った。".into()]
                },
                crate::contract::TranslationSpan {
                    start_block: 2,
                    end_block: 2,
                    outputs: vec!["译｜「おはよう」1".into()]
                },
            ]
        );
        assert_eq!(
            rich.translated_title.as_deref(),
            Some("译｜第一章"),
            "标题译文由守门器从块 0 派生"
        );
        assert_eq!(
            rich.footnotes,
            BTreeMap::from([("fn1".to_owned(), "译｜脚注原文".to_owned())])
        );
        assert_eq!(
            harness.translation_row(&c_rich).await.translation_status,
            chapter_status::TRANSLATED
        );

        let plain = output_of(&harness, &c_plain).await;
        assert_eq!(
            plain
                .spans
                .iter()
                .map(|span| (span.start_block, span.outputs[0].as_str()))
                .collect::<Vec<_>>(),
            vec![(0, "译｜セラは王女である。"), (1, "译｜関係のない文。")]
        );
        assert_eq!(
            harness.translation_row(&c_plain).await.translation_status,
            chapter_status::TRANSLATED
        );

        // 不属于本次运行的章节原样不动
        assert_eq!(
            harness.translation_row(&c_done).await.translation_status,
            chapter_status::TRANSLATED
        );
        assert!(
            harness
                .translation_row(&c_done).await.translation_doc_json
                .is_empty()
        );
        assert!(
            crate::contract::load_chapter_translation(&harness.db, &c_illus, PIPELINE_NAME)
                .await
                .unwrap()
                .is_none(),
            "非 story 章节不写译文行"
        );

        // 没有可译条目的章节以空译文收尾
        assert_eq!(
            harness.translation_row(&c_empty).await.translation_status,
            chapter_status::TRANSLATED
        );
        assert!(output_of(&harness, &c_empty).await.spans.is_empty());

        // 私有状态：章节域状态已回收，只剩全书域术语
        assert_eq!(
            harness.state_rows().await,
            vec![(
                "novel".to_owned(),
                harness.novel_id.clone(),
                STATE_KEY_GLOSSARY.to_owned()
            )]
        );
        assert_eq!(
            harness.section_count().await,
            0,
            "不得读写 chapter_sections"
        );

        // 进度与任务结局
        let job = harness.job_row().await;
        assert_eq!(
            (job.progress_done, job.progress_total, job.progress_unit),
            (6, 6, "block".to_owned()),
            "3 块 + 1 脚注 + 2 段"
        );
        assert_eq!(job.status, premium_job_status::DONE);

        // 术语提取跑了两轮采样；每个请求都带上了本块命中的术语
        let (translations, glossary_calls) = counts(&completer);
        assert_eq!((translations, glossary_calls), (2, 2));
        let prompts = translation_prompts(&completer);
        assert!(
            prompts[0].contains("セラ -> 赛拉 #女性角色"),
            "术语进入提示词：{}",
            prompts[0]
        );
        assert!(prompts[1].contains("セラ -> 赛拉 #女性角色"));
    }

    #[tokio::test]
    async fn partial_failure_keeps_progress_and_the_next_run_only_fixes_the_rest() {
        let harness = Harness::new().await;
        let chapter_id = uid("ch");
        harness
            .story(
                &chapter_id,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(
                    vec![
                        paragraph(0, "壊れた"),
                        paragraph(1, "よい"),
                        paragraph(2, "たのしい"),
                    ],
                    BTreeMap::new(),
                ),
            )
            .await;
        // 「壊れた」这一条始终拿不到译文
        let completer = completer_with(|user| {
            let mut out = String::from("```jsonline\n");
            for (id, text) in parse_request(user) {
                if text == "壊れた" {
                    continue;
                }
                out.push_str(
                    &serde_json::json!({ "id": id, "text": format!("译｜{text}") }).to_string(),
                );
                out.push('\n');
            }
            out.push_str("```");
            Ok(out)
        });

        let err = execute(
            &harness.ctx(
                CancellationToken::new(),
                options(params_json(serde_json::json!({ "concurrency": 1 }))),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect_err("重试预算用尽后运行失败");
        assert!(matches!(err, AppError::Internal(_)), "got {err:?}");

        // 章节没有落库，但进度都在私有状态里
        assert_eq!(
            harness.translation_row(&chapter_id).await.translation_status,
            chapter_status::NO_TRANSLATE
        );
        let stored = harness.items(&chapter_id).await.expect("items row saved");
        let statuses: Vec<ItemStatus> = stored.items.iter().map(|item| item.st).collect();
        assert_eq!(
            statuses,
            vec![
                ItemStatus::Failed,
                ItemStatus::Translated,
                ItemStatus::Translated
            ]
        );
        assert_eq!(stored.items[1].dst, "译｜よい");
        assert_eq!(
            harness.job_row().await.status,
            premium_job_status::RUNNING,
            "失败的运行停在翻译阶段，不把任务标为 done"
        );
        assert_eq!(harness.job_row().await.stage, premium_job_stage::TRANSLATING);
        let (translations, _) = counts(&completer);
        assert_eq!(translations, 3, "整块一次 + 单条两次");

        // 第二次运行：术语直接复用，只请求还没译出的那一条
        let completer = echo_completer();
        execute(
            &harness.ctx(
                CancellationToken::new(),
                options(params_json(serde_json::json!({ "concurrency": 1 }))),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect("second run");

        let (translations, glossary_calls) = counts(&completer);
        assert_eq!(
            (translations, glossary_calls),
            (1, 0),
            "只补未译项，术语不重新提取"
        );
        assert_eq!(
            parse_request(&translation_prompts(&completer)[0]),
            vec![(0, "壊れた".to_owned())]
        );
        assert_eq!(
            harness.translation_row(&chapter_id).await.translation_status,
            chapter_status::TRANSLATED
        );
        assert_eq!(
            output_of(&harness, &chapter_id)
                .await
                .spans
                .iter()
                .map(|span| span.outputs[0].as_str())
                .collect::<Vec<_>>(),
            vec!["译｜壊れた", "译｜よい", "译｜たのしい"],
            "续跑保留上次已译的条目"
        );
        assert!(
            harness.items(&chapter_id).await.is_none(),
            "收尾后回收章节域状态"
        );
        assert_eq!(harness.job_row().await.status, premium_job_status::DONE);
    }

    #[tokio::test]
    async fn cancellation_commits_finished_work_without_finishing_the_job() {
        let harness = Harness::new().await;
        let chapter_id = uid("ch");
        harness
            .story(
                &chapter_id,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(
                    vec![paragraph(0, "あ"), paragraph(1, "い"), paragraph(2, "う")],
                    BTreeMap::new(),
                ),
            )
            .await;
        let token = CancellationToken::new();
        let completer = {
            let token = token.clone();
            completer_with(move |user| {
                token.cancel();
                Ok(echo_response(user))
            })
        };

        execute(
            &harness.ctx(
                token,
                options(params_json(serde_json::json!({
                    "concurrency": 1,
                    "input_token_limit": 0,
                    "glossary_extract": false,
                }))),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect("cancel is not an error");

        assert_eq!(counts(&completer), (1, 0), "在途请求返回后不再派发");
        let stored = harness.items(&chapter_id).await.expect("进度已提交");
        assert_eq!(stored.items[0].st, ItemStatus::Translated);
        assert_eq!(stored.items[1].st, ItemStatus::None);
        assert_eq!(
            harness.translation_row(&chapter_id).await.translation_status,
            chapter_status::NO_TRANSLATE
        );
        let job = harness.job_row().await;
        assert_eq!(
            job.status,
            premium_job_status::RUNNING,
            "取消的运行停在翻译阶段，不把任务标为 done"
        );
        assert_eq!((job.progress_done, job.progress_total), (1, 3));
    }

    #[tokio::test]
    async fn pre_cancelled_run_touches_nothing() {
        let harness = Harness::new().await;
        let chapter_id = uid("ch");
        harness
            .story(
                &chapter_id,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "あ")], BTreeMap::new()),
            )
            .await;
        // 没有可译条目的章节平时会被直接标成已译；已取消的运行连它也不该动
        let empty_chapter_id = uid("ch");
        harness
            .story(
                &empty_chapter_id,
                1,
                chapter_status::NO_TRANSLATE,
                &doc(
                    vec![DocBlock::SceneBreak {
                        idx: 0,
                        style: SceneBreakStyle::Blank,
                    }],
                    BTreeMap::new(),
                ),
            )
            .await;
        let token = CancellationToken::new();
        token.cancel();
        let completer = echo_completer();

        execute(
            &harness.ctx(token, options(params_json(serde_json::json!({})))),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect("cancel is not an error");

        assert_eq!(counts(&completer), (0, 0));
        assert!(
            harness.state_rows().await.is_empty(),
            "不发请求就不落任何状态"
        );
        assert_eq!(
            harness.translation_row(&chapter_id).await.translation_status,
            chapter_status::NO_TRANSLATE
        );
        assert_eq!(
            harness
                .translation_row(&empty_chapter_id).await.translation_status,
            chapter_status::NO_TRANSLATE,
            "空章节也不在取消的运行里被收尾"
        );
    }

    #[tokio::test]
    async fn analyze_only_run_leaves_empty_chapters_untouched() {
        // 空章节的收尾发生在翻译阶段；只跑预分析的任务不该改任何章节状态
        let harness = Harness::new().await;
        let chapter_id = uid("ch");
        harness
            .story(
                &chapter_id,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(
                    vec![DocBlock::SceneBreak {
                        idx: 0,
                        style: SceneBreakStyle::Blank,
                    }],
                    BTreeMap::new(),
                ),
            )
            .await;
        let analyze = options(params_json(
            serde_json::json!({ "glossary_extract": false }),
        ));

        let echo = echo_completer();
        execute(
            &harness.ctx(CancellationToken::new(), analyze),
            &echo,
            &echo,
         true, true, true)
        .await
        .expect("analyze only run");

        assert_eq!(
            harness.translation_row(&chapter_id).await.translation_status,
            chapter_status::NO_TRANSLATE,
            "只跑预分析不收尾空章节"
        );
    }

    #[tokio::test]
    async fn chapters_without_translatable_items_are_finalized_without_requests() {
        let harness = Harness::new().await;
        let only_break = uid("ch");
        harness
            .story(
                &only_break,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(
                    vec![DocBlock::SceneBreak {
                        idx: 0,
                        style: SceneBreakStyle::Blank,
                    }],
                    BTreeMap::new(),
                ),
            )
            .await;
        // 上次运行留下的章节域状态也要一并回收
        crate::pipelines::jsonl_window::state::save_chapter_items(
            &harness.db,
            &harness.novel_id,
            &only_break,
            &ChapterItems {
                v: STATE_VERSION,
                src_fp: "stale".into(),
                items: Vec::new(),
            },
        )
        .await
        .expect("seed stale state");
        let completer = echo_completer();

        execute(
            &harness.ctx(
                CancellationToken::new(),
                options(params_json(serde_json::json!({}))),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect("run");

        assert_eq!(
            counts(&completer),
            (0, 0),
            "全书没有可译条目，也没有东西可提取"
        );
        assert_eq!(
            harness.translation_row(&only_break).await.translation_status,
            chapter_status::TRANSLATED
        );
        assert!(output_of(&harness, &only_break).await.spans.is_empty());
        assert_eq!(
            harness.state_rows().await,
            vec![(
                "novel".to_owned(),
                harness.novel_id.clone(),
                STATE_KEY_GLOSSARY.to_owned()
            )]
        );
        assert_eq!(harness.job_row().await.status, premium_job_status::DONE);
    }

    #[tokio::test]
    async fn glossary_is_reused_until_the_source_changes_or_the_run_is_forced() {
        let harness = Harness::new().await;
        let first = uid("ch");
        harness
            .story(
                &first,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "セラは笑った。")], BTreeMap::new()),
            )
            .await;
        let completer = echo_completer();
        execute(
            &harness.ctx(
                CancellationToken::new(),
                options(params_json(serde_json::json!({}))),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect("first run");
        assert_eq!(counts(&completer), (1, 2));
        let stored: GlossaryState =
            load_novel_state(&harness.db, &harness.novel_id, STATE_KEY_GLOSSARY)
                .await
                .expect("glossary saved");
        assert_eq!(
            stored.entries,
            vec![GlossaryEntry::new("セラ", "赛拉", "女性角色")]
        );
        assert_eq!(stored.completed_rounds, 2);
        assert!(!stored.source_fp.is_empty());

        // 新增一章：全书原文变了，但只多跑一次提取
        let second = uid("ch");
        harness
            .story(
                &second,
                1,
                chapter_status::NO_TRANSLATE,
                &doc(
                    vec![paragraph(0, "ヴァレンは長男である。")],
                    BTreeMap::new(),
                ),
            )
            .await;
        let bootstrap_only = options(params_json(serde_json::json!({})));
        let completer = echo_completer();
        execute(
            &harness.ctx(CancellationToken::new(), bootstrap_only.clone()),
            &completer,
                &completer,
         true, true, true)
        .await
        .expect("bootstrap only");
        assert_eq!(
            counts(&completer),
            (0, 2),
            "原文指纹变了就重新提取；bootstrap_only 不发翻译请求"
        );
        assert_eq!(
            harness.translation_row(&second).await.translation_status,
            chapter_status::NO_TRANSLATE
        );
        assert!(
            harness.items(&second).await.is_none(),
            "没有发翻译请求就不写章节域状态"
        );

        // 原文不再变化：直接复用
        let completer = echo_completer();
        execute(
            &harness.ctx(CancellationToken::new(), bootstrap_only.clone()),
            &completer,
                &completer,
         true, true, true)
        .await
        .expect("bootstrap only again");
        assert_eq!(
            counts(&completer),
            (0, 0),
            "原文未变且已提取完，不再调用模型"
        );

        // 强制重新提取
        let mut bootstrap_only = bootstrap_only;
        bootstrap_only.params = params_json(serde_json::json!({ "glossary_force": true }));
        let completer = echo_completer();
        execute(
            &harness.ctx(CancellationToken::new(), bootstrap_only),
            &completer,
                &completer,
         true, true, true)
        .await
        .expect("forced");
        assert_eq!(counts(&completer), (0, 2));
    }

    #[tokio::test]
    async fn an_interrupted_glossary_ledger_resumes_from_its_last_round() {
        let harness = Harness::new().await;
        let chapter_id = uid("ch");
        harness
            .story(
                &chapter_id,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "セラは笑った。")], BTreeMap::new()),
            )
            .await;
        // 上次只跑完入口轮，还留着一个没查的种子
        let runs = project_runs(
            &harness.db,
            &harness.novel_id,
            &[harness.chapter_row(&chapter_id).await],
        )
        .await
        .expect("project");
        let source_fp = corpus_fingerprint(&runs.iter().collect::<Vec<_>>());
        let mut state = GlossaryState {
            source_fp: source_fp.clone(),
            completed_rounds: 1,
            ..GlossaryState::default()
        };
        state.push_seeds(1, vec![Seed::new("追查セラ", vec!["セラ".into()])]);
        save_novel_state(&harness.db, &harness.novel_id, STATE_KEY_GLOSSARY, &state)
            .await
            .expect("seed ledger");

        let completer = echo_completer();
        let bootstrap_only = options(params_json(serde_json::json!({})));
        execute(
            &harness.ctx(CancellationToken::new(), bootstrap_only),
            &completer,
                &completer,
         true, true, true)
        .await
        .expect("bootstrap only");

        assert_eq!(
            counts(&completer),
            (0, 1),
            "接着第 2 轮的种子轮跑完，不再重新采样"
        );
        let user = completer.calls.lock().expect("calls lock")[0].1.clone();
        assert!(
            user.contains("【本轮调查的种子】"),
            "已有未消耗种子时直接进入种子轮：{user}"
        );
        let stored: GlossaryState =
            load_novel_state(&harness.db, &harness.novel_id, STATE_KEY_GLOSSARY)
                .await
                .expect("glossary saved");
        assert_eq!(stored.completed_rounds, 2);
        assert!(stored.seeds[&1][0].consumed);
    }

    #[tokio::test]
    async fn target_chapters_limits_translation_but_not_the_glossary() {
        let harness = Harness::new().await;
        let (c0, c1, c2) = (uid("ch"), uid("ch"), uid("ch"));
        harness
            .story(
                &c0,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "ゼロ")], BTreeMap::new()),
            )
            .await;
        harness
            .story(
                &c1,
                1,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "セラは王女である。")], BTreeMap::new()),
            )
            .await;
        harness
            .story(
                &c2,
                2,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "ツー")], BTreeMap::new()),
            )
            .await;
        let completer = echo_completer();
        let mut options = options(params_json(serde_json::json!({})));
        options.target_chapters = Some(vec![1]);

        execute(&harness.ctx(CancellationToken::new(), options), &completer, &completer, true, true, false)
            .await
            .expect("run");

        assert_eq!(
            counts(&completer),
            (1, 2),
            "只翻译选中的章；术语面向全书提取"
        );
        assert_eq!(
            harness.translation_row(&c1).await.translation_status,
            chapter_status::TRANSLATED
        );
        for untouched in [&c0, &c2] {
            assert_eq!(
                harness.translation_row(untouched).await.translation_status,
                chapter_status::NO_TRANSLATE
            );
            assert!(harness.items(untouched).await.is_none());
        }
        let job = harness.job_row().await;
        assert_eq!((job.progress_done, job.progress_total), (1, 1));
        assert_eq!(job.status, premium_job_status::DONE);
    }

    #[tokio::test]
    async fn stale_chapter_states_are_pruned_but_live_progress_is_kept() {
        let harness = Harness::new().await;
        let (c_live, c_settled, c_outside) = (uid("ch"), uid("ch"), uid("ch"));
        harness
            .story(
                &c_live,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(
                    vec![paragraph(0, "あ"), paragraph(1, "い")],
                    BTreeMap::new(),
                ),
            )
            .await;
        harness
            .story(
                &c_settled,
                1,
                chapter_status::TRANSLATED,
                &doc(vec![paragraph(0, "う")], BTreeMap::new()),
            )
            .await;
        harness
            .story(
                &c_outside,
                2,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "え")], BTreeMap::new()),
            )
            .await;
        // 上次运行留下的进度：一条属于已结算的章节（过期），一条属于仍在待译的章节
        let pending_state = |text: &str| ChapterItems {
            v: STATE_VERSION,
            src_fp: "ignored".into(),
            items: vec![ItemState {
                k: ItemKey::Block(0),
                src: text.into(),
                dst: format!("译｜{text}"),
                st: ItemStatus::Translated,
                rc: 0,
            }],
        };
        save_chapter_items(
            &harness.db,
            &harness.novel_id,
            &c_live,
            &pending_state("あ"),
        )
        .await
        .expect("seed live state");
        save_chapter_items(
            &harness.db,
            &harness.novel_id,
            &c_settled,
            &pending_state("う"),
        )
        .await
        .expect("seed stale state");
        save_chapter_items(
            &harness.db,
            &harness.novel_id,
            &c_outside,
            &pending_state("え"),
        )
        .await
        .expect("seed outside state");
        let completer = echo_completer();
        let mut options = options(params_json(
            serde_json::json!({ "glossary_extract": false, "input_token_limit": 0 }),
        ));
        options.target_chapters = Some(vec![0]);

        execute(&harness.ctx(CancellationToken::new(), options), &completer, &completer, true, true, false)
            .await
            .expect("run");

        assert_eq!(
            parse_request(&translation_prompts(&completer)[0]),
            vec![(0, "い".to_owned())],
            "切片之内：上次已译的条目不再请求"
        );
        assert!(
            harness.items(&c_settled).await.is_none(),
            "已结算章节的残留状态被回收"
        );
        assert!(
            harness.items(&c_outside).await.is_some(),
            "切片之外、仍在待译的章节保留进度"
        );
        assert!(harness.items(&c_live).await.is_none(), "收尾后回收");
    }

    #[tokio::test]
    async fn user_glossary_entries_win_over_extracted_ones() {
        let harness = Harness::new().await;
        let chapter_id = uid("ch");
        harness
            .story(
                &chapter_id,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "セラは笑った。")], BTreeMap::new()),
            )
            .await;
        super::state::save_novel_state(
            &harness.db,
            &harness.novel_id,
            super::state::STATE_KEY_GLOSSARY_USER,
            &vec![super::glossary::UserGlossaryEntry {
                id: uid("gt"),
                src: "セラ".into(),
                dst: "塞拉".into(),
                info: "用户指定的译名".into(),
            }],
        )
        .await
        .expect("seed user glossary");
        let completer = echo_completer();

        execute(
            &harness.ctx(
                CancellationToken::new(),
                options(params_json(serde_json::json!({}))),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect("run");

        let prompt = &translation_prompts(&completer)[0];
        assert!(prompt.contains("セラ -> 塞拉 #用户指定的译名"), "{prompt}");
        assert!(!prompt.contains("赛拉"), "与用户术语同源的提取条目被丢弃");
    }

    #[tokio::test]
    async fn a_chapter_rejected_by_the_contract_does_not_take_the_others_down() {
        let harness = Harness::new().await;
        let (c_bad, c_good) = (uid("ch"), uid("ch"));
        harness
            .story(
                &c_bad,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "あ")], BTreeMap::new()),
            )
            .await;
        harness
            .story(
                &c_good,
                1,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "い")], BTreeMap::new()),
            )
            .await;
        let mut bad = ChapterRun::project(&harness.chapter_row(&c_bad).await).expect("project");
        // 清洗之后什么都不剩的「译文」：过不了后向契约
        bad.items[0].dst = "<script>x</script>".into();
        bad.items[0].st = ItemStatus::Translated;
        assert!(strip_micro_markup("<script>x</script>").trim().is_empty());
        let mut good = ChapterRun::project(&harness.chapter_row(&c_good).await).expect("project");
        good.items[0].dst = "訳文".into();
        good.items[0].st = ItemStatus::Translated;
        let mut sink = DbWaveSink::new(&harness.db, &harness.novel_id, &harness.job_id);

        sink.on_wave_done(&[bad, good])
            .await
            .expect("提交本身不失败");

        assert_eq!(sink.unfinalizable, vec![c_bad.clone()]);
        assert_eq!(
            harness.translation_row(&c_bad).await.translation_status,
            chapter_status::NO_TRANSLATE
        );
        let stored = harness
            .items(&c_bad)
            .await
            .expect("译文留在私有状态里等待下次落库");
        assert_eq!(stored.items[0].st, ItemStatus::Translated);
        assert_eq!(
            harness.translation_row(&c_good).await.translation_status,
            chapter_status::TRANSLATED
        );
        assert!(harness.items(&c_good).await.is_none());
        assert_eq!(sink.settled.len(), 2, "两类章节都不会在后续波次里重复处理");

        // 下次运行：清洗后不可见的「译文」不会被采信，这一章重新请求并正常收尾
        let completer = echo_completer();
        execute(
            &harness.ctx(
                CancellationToken::new(),
                options(params_json(
                    serde_json::json!({ "glossary_extract": false }),
                )),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect("second run");
        assert_eq!(
            counts(&completer).0,
            1,
            "已收尾的章节不再请求，只重做被拒绝的那一章"
        );
        assert_eq!(
            harness.translation_row(&c_bad).await.translation_status,
            chapter_status::TRANSLATED
        );
        assert_eq!(harness.job_row().await.status, premium_job_status::DONE);
    }

    #[tokio::test]
    async fn transport_failure_aborts_without_finishing_anything() {
        let harness = Harness::new().await;
        let chapter_id = uid("ch");
        harness
            .story(
                &chapter_id,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "あ")], BTreeMap::new()),
            )
            .await;
        let completer =
            FakeCompleter::with(|_, _, _| Err(CompleteError::Transport("status=503".into())));

        let err = execute(
            &harness.ctx(
                CancellationToken::new(),
                options(params_json(serde_json::json!({}))),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect_err("transport failure must abort");

        assert!(matches!(err, AppError::Internal(_)), "got {err:?}");
        assert_eq!(
            completer.call_count(),
            1,
            "提取阶段撞上传输层错误后立即中止"
        );
        assert_eq!(
            harness.translation_row(&chapter_id).await.translation_status,
            chapter_status::NO_TRANSLATE
        );
        assert!(
            harness.items(&chapter_id).await.is_none(),
            "没有发翻译请求就不写章节域状态"
        );
        assert_eq!(
            harness.job_row().await.status,
            premium_job_status::RUNNING,
            "中止在术语阶段：任务仍是 running"
        );
        assert_eq!(harness.job_row().await.stage, premium_job_stage::GLOSSARY);
    }

    #[tokio::test]
    async fn an_analysis_only_run_reports_rounds_and_stays_in_the_analysis_stage() {
        let harness = Harness::new().await;
        let chapter_id = uid("ch");
        harness
            .story(
                &chapter_id,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "セラは笑った。")], BTreeMap::new()),
            )
            .await;
        let completer = echo_completer();
        let bootstrap_only = options(params_json(serde_json::json!({})));

        execute(
            &harness.ctx(CancellationToken::new(), bootstrap_only),
            &completer,
                &completer,
         true, true, true)
        .await
        .expect("analysis only");

        assert_eq!(counts(&completer), (0, 2), "只提取术语，不发翻译请求");
        let job = harness.job_row().await;
        // 术语动作到此为止：不翻章节，任务状态留给 worker 收尾
        assert_eq!(job.status, premium_job_status::RUNNING, "术语动作不翻任何章节");
        assert_eq!(job.stage, premium_job_stage::GLOSSARY);
        assert_eq!(
            (
                job.progress_done,
                job.progress_total,
                job.progress_unit.as_str()
            ),
            (2, 4, "round"),
            "进度按轮上报：跑了 2 轮，上限 4 轮"
        );
        assert_eq!(
            harness.translation_row(&chapter_id).await.translation_status,
            chapter_status::NO_TRANSLATE
        );

        // 界面随后能读到提取结果
        let terms = JsonlWindowPipeline
            .glossary().unwrap().list(&harness.db, &harness.novel_id).await
            .expect("analysis terms");
        assert_eq!(
            terms,
            vec![GlossaryTerm {
                id: String::new(),
                source: "セラ".into(),
                target: "赛拉".into(),
                note: Some("女性角色".into()),
                origin: GLOSSARY_ORIGIN_PIPELINE.to_string(),
            }]
        );
    }

    #[tokio::test]
    async fn a_translate_run_reports_blocks_again_after_the_glossary_rounds() {
        let harness = Harness::new().await;
        let chapter_id = uid("ch");
        harness
            .story(
                &chapter_id,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(
                    vec![paragraph(0, "あ"), paragraph(1, "い")],
                    BTreeMap::new(),
                ),
            )
            .await;
        let completer = echo_completer();

        execute(
            &harness.ctx(
                CancellationToken::new(),
                options(params_json(serde_json::json!({}))),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect("translate");

        // 术语阶段按轮上报过 2/4；进入翻译后任务行换回块进度
        let job = harness.job_row().await;
        assert_eq!(
            (
                job.progress_done,
                job.progress_total,
                job.progress_unit.as_str()
            ),
            (2, 2, "block")
        );
        assert_eq!(job.status, premium_job_status::DONE);
    }

    #[tokio::test]
    async fn clearing_translation_state_drops_chapter_progress_but_keeps_the_glossary() {
        let harness = Harness::new().await;
        let chapter_id = uid("ch");
        harness
            .story(
                &chapter_id,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "セラは笑った。")], BTreeMap::new()),
            )
            .await;
        // 没有术语的全新状态：界面读到空
        assert!(
            JsonlWindowPipeline
                .glossary().unwrap().list(&harness.db, &harness.novel_id).await
                .expect("no terms yet")
                .is_empty()
        );

        // 上次运行留下的半成品：章节域进度 + 全书域术语
        let run = ChapterRun::project(&harness.chapter_row(&chapter_id).await).expect("project");
        let mut stored = run.to_state();
        stored.items[0].dst = "既存訳文".into();
        stored.items[0].st = ItemStatus::Translated;
        save_chapter_items(&harness.db, &harness.novel_id, &chapter_id, &stored)
            .await
            .expect("seed items");
        let mut glossary = GlossaryState::default();
        glossary
            .entries
            .push(GlossaryEntry::new("セラ", "赛拉", "女性角色"));
        save_novel_state(
            &harness.db,
            &harness.novel_id,
            STATE_KEY_GLOSSARY,
            &glossary,
        )
        .await
        .expect("seed glossary");

        JsonlWindowPipeline
            .clear_translation_state(&harness.db, &harness.novel_id)
            .await
            .expect("clear");

        assert!(
            harness.items(&chapter_id).await.is_none(),
            "章节域进度被清掉，重译时全部重新请求"
        );
        let kept: GlossaryState =
            load_novel_state(&harness.db, &harness.novel_id, STATE_KEY_GLOSSARY)
                .await
                .expect("glossary kept");
        assert_eq!(kept.entries.len(), 1, "术语是预分析产物，保留");
    }

    #[tokio::test]
    async fn invalid_params_are_rejected_before_touching_the_database() {
        let harness = Harness::new().await;
        let completer = echo_completer();

        let err = execute(
            &harness.ctx(
                CancellationToken::new(),
                options(serde_json::json!({ "input_token_limt": 512 })),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect_err("unknown params must fail");
        assert!(matches!(err, AppError::BadRequest(_)), "got {err:?}");
        assert_eq!(completer.call_count(), 0);
        assert!(harness.state_rows().await.is_empty());
    }

    #[tokio::test]
    async fn a_rerun_after_everything_is_translated_just_closes_the_job() {
        let harness = Harness::new().await;
        let chapter_id = uid("ch");
        harness
            .story(
                &chapter_id,
                0,
                chapter_status::NO_TRANSLATE,
                &doc(vec![paragraph(0, "あ")], BTreeMap::new()),
            )
            .await;
        // 模拟「译文都齐了、但落库之前中断」：章节仍是待译，私有状态里全部已译
        let run = ChapterRun::project(&harness.chapter_row(&chapter_id).await).expect("project");
        let mut stored = run.to_state();
        for item in &mut stored.items {
            item.dst = "既存訳文".into();
            item.st = ItemStatus::Translated;
        }
        save_chapter_items(&harness.db, &harness.novel_id, &chapter_id, &stored)
            .await
            .expect("seed state");
        let completer = echo_completer();

        execute(
            &harness.ctx(
                CancellationToken::new(),
                options(params_json(
                    serde_json::json!({ "glossary_extract": false }),
                )),
            ),
            &completer,
                &completer,
         true, true, false)
        .await
        .expect("run");

        assert_eq!(counts(&completer), (0, 0), "没有待译条目就不发请求");
        assert_eq!(
            harness.translation_row(&chapter_id).await.translation_status,
            chapter_status::TRANSLATED
        );
        assert_eq!(
            output_of(&harness, &chapter_id).await.spans[0].outputs,
            vec!["既存訳文"]
        );
        assert!(harness.items(&chapter_id).await.is_none());
        assert_eq!(harness.job_row().await.status, premium_job_status::DONE);
    }

    #[test]
    fn select_chapters_filters_by_zero_based_chapter_index() {
        let row = |id: &str, idx: i64| chapters::Model {
            id: id.into(),
            novel_id: "n".into(),
            chapter_idx: idx,
            title: None,
            chapter_kind: "story".into(),
            source_text: String::new(),
            normalized_text: String::new(),
            source_doc_json: String::new(),
            source_text_scalar_count: 0,
            summary: None,
        };
        let pending = vec![row("a", 0), row("b", 1), row("c", 2)];
        let ids = |selected: Vec<chapters::Model>| {
            selected
                .into_iter()
                .map(|chapter| chapter.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(select_chapters(pending.clone(), None)),
            vec!["a", "b", "c"]
        );
        assert_eq!(
            ids(select_chapters(pending.clone(), Some(&[2, 0]))),
            vec!["a", "c"],
            "保持章节顺序"
        );
        assert!(select_chapters(pending, Some(&[9])).is_empty());
    }

    #[test]
    fn fingerprint_follows_source_text_in_chapter_order() {
        let run = |text: &str| {
            ChapterRun::project(
                &crate::pipelines::jsonl_window::state::test_support::chapter_with_doc(
                    "c1",
                    &crate::pipelines::jsonl_window::state::test_support::paragraphs_doc(&[text]),
                ),
            )
            .expect("project")
        };
        let (a, b, c) = (run("あ"), run("い"), run("あ"));
        assert_eq!(corpus_fingerprint(&[&a, &b]), corpus_fingerprint(&[&a, &b]));
        assert_ne!(
            corpus_fingerprint(&[&a, &b]),
            corpus_fingerprint(&[&b, &a]),
            "章节顺序影响指纹"
        );
        assert_ne!(
            corpus_fingerprint(&[&a, &b]),
            corpus_fingerprint(&[&a, &c]),
            "原文变化影响指纹"
        );
        assert_eq!(corpus_fingerprint(&[]).len(), 64);
    }

    #[test]
    fn progress_counts_footnote_items_as_blocks() {
        let run = ChapterRun::project(
            &crate::pipelines::jsonl_window::state::test_support::chapter_with_doc(
                "c1",
                &crate::pipelines::jsonl_window::state::test_support::sample_doc(),
            ),
        )
        .expect("project");
        assert_eq!(progress_of(&[run]), (0, 4), "标题 + 段落 + 图注 + 脚注");
        let mut translated = ChapterRun::project(
            &crate::pipelines::jsonl_window::state::test_support::chapter_with_doc(
                "c1",
                &crate::pipelines::jsonl_window::state::test_support::sample_doc(),
            ),
        )
        .expect("project");
        translated.items[0].st = ItemStatus::Translated;
        assert_eq!(progress_of(&[translated]), (1, 4));
        assert_eq!(progress_of(&[]), (0, 0));
    }
}
