//! 分波并发执行：每个请求一返回就写回章节状态并上报进度，一波结束再统一落盘、收尾、规划下一波。
//!
//! 只对「内容无效」做有限收敛（对半切 → 逐条）。传输层错误在 `LlmClient` 内部退避重试之后仍然失败时，
//! 当前这一波结束后立即中止并保留已提交的部分，避免对故障中的供应商放大请求。

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use common::error::{AppError, AppResult};
use futures::stream::{self, StreamExt};
use tokio_util::sync::CancellationToken;

use crate::llm_client::{LlmClient, LlmMessage, LlmRequest};
use crate::pipelines::jsonl_window::decoder::{
    align_decoded, decode_jsonl, strip_leading_analysis,
};
use crate::pipelines::jsonl_window::glossary::{CompiledGlossary, format_entries};
use crate::pipelines::jsonl_window::params::JsonlWindowParams;
use crate::pipelines::jsonl_window::planner::{Chunk, plan_retry};
use crate::pipelines::jsonl_window::prompt::{UserPromptParts, build_system, build_user};
use crate::pipelines::jsonl_window::state::{ChapterRun, ItemState, ItemStatus};

/// 模型补全的最小抽象：生产环境由 [`LlmClient`] 实现，测试用可编排的桩，整个引擎不联网可测。
/// `cancel`：任务取消时丢弃进行中的请求，返回 [`CompleteError::Cancelled`]。
#[async_trait]
pub trait Completer: Send + Sync {
    /// 非结构化补全，返回模型的完整回复文本。
    async fn complete_text(
        &self,
        system: &str,
        user: &str,
        cancel: &CancellationToken,
    ) -> Result<String, CompleteError>;

    /// 结构化补全：优先按 JSON Schema 严格输出，不支持时退回带 schema 说明的降级提示词。
    async fn complete_json(
        &self,
        system: &str,
        user: &str,
        fallback_system: &str,
        schema: &serde_json::Value,
        cancel: &CancellationToken,
    ) -> Result<String, CompleteError>;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CompleteError {
    /// 传输层或供应商侧失败（网络、HTTP 状态、鉴权、响应无法解析）。重试只会放大请求，直接中止运行。
    #[error("llm request failed: {0}")]
    Transport(String),
    /// 模型输出被截断或超出续写上限。属于内容问题，交给切块重试收敛。
    #[error("llm output incomplete: {0}")]
    Incomplete(String),
    /// 任务被取消：进行中的请求已丢弃，按取消收尾，不算失败。
    #[error("llm request cancelled")]
    Cancelled,
}

fn map_provider_error(err: crate::providers::LlmProviderError) -> CompleteError {
    use crate::providers::LlmProviderError as E;
    match err {
        E::AbnormalFinish(_) | E::ContinuationExceeded(_) | E::ContinuationRoundsExceeded(_) => {
            CompleteError::Incomplete(err.to_string())
        }
        E::Cancelled => CompleteError::Cancelled,
        E::RequestSerialize(_)
        | E::Network(_)
        | E::HttpStatus { .. }
        | E::ResponseParse { .. }
        | E::Unsupported { .. } => {
            CompleteError::Transport(err.to_string())
        }
    }
}

/// [LlmClient] 叠加流水线固定请求参数（temperature 等）后的视图；流水线内部只认 &dyn Completer。
pub(crate) struct ParamCompleter {
    client: Arc<LlmClient>,
    overlay: serde_json::Value,
}

impl ParamCompleter {
    pub(crate) fn new(client: Arc<LlmClient>, overlay: serde_json::Value) -> Self {
        Self { client, overlay }
    }
}

#[async_trait]
impl Completer for ParamCompleter {    async fn complete_text(
        &self,
        system: &str,
        user: &str,
        cancel: &CancellationToken,
    ) -> Result<String, CompleteError> {
        let mut history = vec![LlmMessage::user(user)];
        self.client.complete(LlmRequest {
            history: &mut history,
            system,
            fallback_system: None,
            schema: None,
            extra_param_overlay: Some(&self.overlay),
            cancel: Some(cancel),
        })
        .await
        .map_err(map_provider_error)
    }

    async fn complete_json(
        &self,
        system: &str,
        user: &str,
        fallback_system: &str,
        schema: &serde_json::Value,
        cancel: &CancellationToken,
    ) -> Result<String, CompleteError> {
        let mut history = vec![LlmMessage::user(user)];
        self.client.complete(LlmRequest {
            history: &mut history,
            system,
            fallback_system: Some(fallback_system),
            schema: Some(schema),
            extra_param_overlay: Some(&self.overlay),
            cancel: Some(cancel),
        })
        .await
        .map_err(map_provider_error)
    }
}

/// 一次运行内所有块共用的提示词模板：system 只算一次，保持稳定。
pub struct PromptTemplates<'a> {
    pub system: String,
    pub params: &'a JsonlWindowParams,
}

impl<'a> PromptTemplates<'a> {
    pub fn new(params: &'a JsonlWindowParams, target_language: &str) -> Self {
        Self {
            system: build_system(params, target_language),
            params,
        }
    }

    /// 组装一个块的 user 消息。术语只按本块原文（去标记后）激活，参考上下文不计入术语匹配。
    fn user_message(
        &self,
        chapter: &ChapterRun,
        chunk: &Chunk,
        glossary: &CompiledGlossary,
    ) -> String {
        let source_texts = |indexes: &[usize]| -> Vec<&str> {
            indexes
                .iter()
                .filter_map(|&index| chapter.items.get(index))
                .map(|item| item.src.as_str())
                .collect()
        };
        let request_texts = source_texts(&chunk.item_indexes);
        let plain_texts: Vec<&str> = chunk
            .item_indexes
            .iter()
            .filter_map(|&index| chapter.plain.get(index))
            .map(String::as_str)
            .collect();
        let glossary_lines = format_entries(&glossary.activate(&plain_texts));
        build_user(&UserPromptParts {
            preceding: &source_texts(&chunk.precedings),
            following: &source_texts(&chunk.followings),
            glossary_lines: &glossary_lines,
            request_texts: &request_texts,
        })
    }
}

/// 单块的解码结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkResult {
    /// 按请求位置给出译文，`None` 表示这一条没有有效译文。
    pub translations: Vec<Option<String>>,
}

/// 执行一个块：组装提示词 → 调模型 → 剥离思考块 → 解码 → 按 id 对齐。
pub async fn execute_chunk(
    completer: &dyn Completer,
    templates: &PromptTemplates<'_>,
    chapter: &ChapterRun,
    glossary: &CompiledGlossary,
    chunk: &Chunk,
    cancel: &CancellationToken,
) -> Result<ChunkResult, CompleteError> {
    let user = templates.user_message(chapter, chunk, glossary);
    execute_prepared(completer, &templates.system, &user, chunk.item_indexes.len(), cancel).await
}

/// [`execute_chunk`] 的后半段：提示词已经组装好，不再借用章节状态，调用方可以边收结果边改写章节。
async fn execute_prepared(
    completer: &dyn Completer,
    system: &str,
    user: &str,
    expected: usize,
    cancel: &CancellationToken,
) -> Result<ChunkResult, CompleteError> {
    let response = completer.complete_text(system, user, cancel).await?;
    let (_, body) = strip_leading_analysis(&response);
    let decoded = decode_jsonl(&body);
    Ok(ChunkResult {
        translations: align_decoded(decoded, expected),
    })
}

/// 运行过程的回调。两个方法返回 `Err` 都会中止运行。
#[async_trait]
pub trait WaveSink: Send {
    /// 一个请求返回、译文写回章节状态之后调用：用来上报进度，让前端按块推进而不是按波推进。
    /// 默认什么都不做。
    async fn on_item_done(&mut self, _chapters: &[ChapterRun]) -> AppResult<()> {
        Ok(())
    }

    /// 一波结束后的回调：持久化已变更的章节、收尾完成的章节。
    async fn on_wave_done(&mut self, chapters: &[ChapterRun]) -> AppResult<()>;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunStats {
    /// 实际发出的模型请求数。
    pub requests: usize,
    /// 一条有效译文都没有的请求数。
    pub invalid_responses: usize,
    /// 执行过的波数。
    pub waves: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOutcome {
    pub stats: RunStats,
    pub cancelled: bool,
}

struct WaveItem {
    chunk: Chunk,
    outcome: Result<ChunkResult, CompleteError>,
}

/// 一波最多放多少个块：并发数的 8 倍，夹在 16 到 64 之间。
///
/// 波结束才落盘、收尾章节、上报进度，所以波不能太大——整本当成一波的话，一本大书要到最后
/// 才有进度，中途出事丢得也多；也不能太小——波尾在途请求越来越少，并发度会掉下来。
pub(crate) fn wave_size(concurrency: usize) -> usize {
    (concurrency.max(1) * 8).clamp(16, 64)
}

/// 运行整个计划。`queue` 是初始块；返回时 `chapters` 里的条目状态即为最终状态。
///
/// 队列按 [`wave_size`] 分成若干波；每个请求返回后立刻回调 [`WaveSink::on_item_done`]（上报进度），
/// 每波结束提交一次（落盘、收尾、规划重试）。
/// - 取消：在途请求不被打断，返回后不再派发；已完成的译文照常保留，`cancelled` 置真。
/// - 传输层失败：当前这一波结束并提交之后返回 `Err`，之前各波的结果不受影响。
pub async fn run_waves<S: WaveSink>(
    chapters: &mut [ChapterRun],
    queue: VecDeque<Chunk>,
    completer: &dyn Completer,
    templates: &PromptTemplates<'_>,
    glossary: &CompiledGlossary,
    cancel: &CancellationToken,
    sink: &mut S,
) -> AppResult<RunOutcome> {
    let concurrency = templates.params.concurrency;
    let mut queue = queue;
    let mut stats = RunStats::default();
    let mut transport_error: Option<String> = None;

    while !queue.is_empty() {
        if cancel.is_cancelled() {
            return Ok(RunOutcome {
                stats,
                cancelled: true,
            });
        }
        // 每波只取队首的若干块；重试块排在队尾，留到后面的波
        let take = queue.len().min(wave_size(concurrency));
        let chunks: Vec<Chunk> = queue.drain(..take).collect();
        stats.waves += 1;

        // 提示词在发请求之前组装好，在途请求就不借用章节状态，结果一返回就能写回去
        let prepared: Vec<(Chunk, Option<String>)> = chunks
            .into_iter()
            .map(|chunk| {
                let user = chapters
                    .get(chunk.chapter_index)
                    .map(|chapter| templates.user_message(chapter, &chunk, glossary));
                (chunk, user)
            })
            .collect();
        // 一个请求撞上传输层错误后，这一波里还没发出的请求不再发出
        let abort = Arc::new(AtomicBool::new(false));
        let mut results = stream::iter(prepared)
            .map(|(chunk, user)| {
                let abort = Arc::clone(&abort);
                async move {
                    if cancel.is_cancelled() || abort.load(Ordering::Relaxed) {
                        return None;
                    }
                    let outcome = match user {
                        Some(user) => {
                            execute_prepared(
                                completer,
                                &templates.system,
                                &user,
                                chunk.item_indexes.len(),
                                cancel,
                            )
                            .await
                        }
                        None => Err(CompleteError::Transport(format!(
                            "chunk references unknown chapter {}",
                            chunk.chapter_index
                        ))),
                    };
                    if matches!(
                        outcome,
                        Err(CompleteError::Transport(_)) | Err(CompleteError::Cancelled)
                    ) {
                        abort.store(true, Ordering::Relaxed);
                    }
                    Some(WaveItem { chunk, outcome })
                }
            })
            .buffer_unordered(concurrency);

        let mut retries = Vec::new();
        while let Some(item) = results.next().await {
            let Some(item) = item else {
                continue;
            };
            retries.extend(apply_outcome(chapters, &mut stats, &mut transport_error, item));
            sink.on_item_done(chapters).await?;
        }

        sink.on_wave_done(chapters).await?;

        if let Some(message) = transport_error {
            return Err(AppError::Internal(anyhow::anyhow!(
                "jsonl_window: llm request failed after retries: {message}"
            )));
        }
        if cancel.is_cancelled() {
            return Ok(RunOutcome {
                stats,
                cancelled: true,
            });
        }
        queue.extend(retries);
    }

    Ok(RunOutcome {
        stats,
        cancelled: false,
    })
}

/// 把一个已返回请求的结果写回章节状态；返回需要排进后面波次重试的块。
fn apply_outcome(
    chapters: &mut [ChapterRun],
    stats: &mut RunStats,
    transport_error: &mut Option<String>,
    WaveItem { chunk, outcome }: WaveItem,
) -> Vec<Chunk> {
    let Some(chapter) = chapters.get_mut(chunk.chapter_index) else {
        return Vec::new();
    };
    match outcome {
        Ok(result) => {
            stats.requests += 1;
            let failed = apply_translations(chapter, &chunk, result.translations);
            if failed.is_empty() {
                return Vec::new();
            }
            if failed.len() == chunk.item_indexes.len() {
                stats.invalid_responses += 1;
            }
            mark_failed(chapter, &chunk, &failed);
            plan_retry(&chunk, &failed)
        }
        Err(CompleteError::Incomplete(_)) => {
            stats.requests += 1;
            stats.invalid_responses += 1;
            let failed: Vec<usize> = (0..chunk.item_indexes.len()).collect();
            mark_failed(chapter, &chunk, &failed);
            plan_retry(&chunk, &failed)
        }
        Err(CompleteError::Transport(message)) => {
            stats.requests += 1;
            transport_error.get_or_insert(message);
            Vec::new()
        }
        // 任务已取消：波次结束后由下方的取消检查收尾
        Err(CompleteError::Cancelled) => Vec::new(),
    }
}

/// 写回有效译文，返回没有拿到译文的请求位置。
fn apply_translations(
    chapter: &mut ChapterRun,
    chunk: &Chunk,
    translations: Vec<Option<String>>,
) -> Vec<usize> {
    let mut failed = Vec::new();
    for (position, translation) in translations.into_iter().enumerate() {
        let Some(item) = item_mut(chapter, chunk, position) else {
            continue;
        };
        match translation {
            Some(text) => {
                item.dst = text;
                item.st = ItemStatus::Translated;
            }
            None => failed.push(position),
        }
    }
    failed
}

fn mark_failed(chapter: &mut ChapterRun, chunk: &Chunk, positions: &[usize]) {
    for &position in positions {
        if let Some(item) = item_mut(chapter, chunk, position)
            && item.st != ItemStatus::Translated
        {
            item.st = ItemStatus::Failed;
            item.rc = chunk.retry_count;
        }
    }
}

fn item_mut<'a>(
    chapter: &'a mut ChapterRun,
    chunk: &Chunk,
    position: usize,
) -> Option<&'a mut ItemState> {
    chapter.items.get_mut(*chunk.item_indexes.get(position)?)
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::Mutex;

    use super::*;
    use crate::pipelines::jsonl_window::planner::{ItemMetric, measure_chapter, plan};
    use crate::pipelines::jsonl_window::state::test_support::chapter_run;
    use crate::pipelines::jsonl_window::token_count::CharCounter;

    type Responder = Box<dyn FnMut(usize, &str, &str) -> Result<String, CompleteError> + Send>;

    enum Behavior {
        Echo,
        Custom(Responder),
    }

    /// 可编排的模型桩：默认把每条原文回显成 `译｜原文`，也可以按调用序号自定义回复。
    pub(crate) struct FakeCompleter {
        behavior: Mutex<Behavior>,
        pub calls: Mutex<Vec<(String, String)>>,
    }

    impl FakeCompleter {
        pub(crate) fn echo() -> Self {
            Self {
                behavior: Mutex::new(Behavior::Echo),
                calls: Mutex::new(Vec::new()),
            }
        }

        pub(crate) fn with(
            responder: impl FnMut(usize, &str, &str) -> Result<String, CompleteError> + Send + 'static,
        ) -> Self {
            Self {
                behavior: Mutex::new(Behavior::Custom(Box::new(responder))),
                calls: Mutex::new(Vec::new()),
            }
        }

        pub(crate) fn call_count(&self) -> usize {
            self.calls.lock().expect("calls lock").len()
        }
    }

    #[async_trait]
    impl Completer for FakeCompleter {
        async fn complete_text(
            &self,
            system: &str,
            user: &str,
            _cancel: &CancellationToken,
        ) -> Result<String, CompleteError> {
            let call = self.call_count();
            self.calls
                .lock()
                .expect("calls lock")
                .push((system.to_owned(), user.to_owned()));
            let mut behavior = self.behavior.lock().expect("behavior lock");
            match &mut *behavior {
                Behavior::Echo => Ok(echo_response(user)),
                Behavior::Custom(responder) => responder(call, system, user),
            }
        }

        async fn complete_json(
            &self,
            system: &str,
            user: &str,
            _fallback_system: &str,
            _schema: &serde_json::Value,
            cancel: &CancellationToken,
        ) -> Result<String, CompleteError> {
            self.complete_text(system, user, cancel).await
        }
    }

    /// 从 user 消息里取出待译条目的 `(id, 原文)`。
    pub(crate) fn parse_request(user: &str) -> Vec<(u64, String)> {
        let (_, block) = user
            .rsplit_once("```jsonline\n")
            .expect("user prompt has a jsonline block");
        let block = block.strip_suffix("\n```").unwrap_or(block);
        block
            .lines()
            .filter_map(|line| {
                let value: serde_json::Value = serde_json::from_str(line).ok()?;
                Some((
                    value.get("id")?.as_u64()?,
                    value.get("text")?.as_str()?.to_owned(),
                ))
            })
            .collect()
    }

    /// 把每条原文回显成一行合法的 JSONL，并带上开头的思考块。
    pub(crate) fn echo_response(user: &str) -> String {
        let mut out = String::from(
            "<analysis>\n- 语境：测试\n- 处理：原样回显\n</analysis>\n\n```jsonline\n",
        );
        for (id, text) in parse_request(user) {
            let plain = common::doc_ir::strip_micro_markup(&text);
            let line = serde_json::json!({ "id": id, "text": format!("译｜{plain}") });
            out.push_str(&line.to_string());
            out.push('\n');
        }
        out.push_str("```");
        out
    }

    /// 按文本长度切块，返回初始队列。
    pub(crate) fn plan_queue(runs: &[ChapterRun], limit: usize) -> VecDeque<Chunk> {
        let metrics: Vec<ItemMetric> = runs
            .iter()
            .enumerate()
            .flat_map(|(chapter_index, run)| measure_chapter(run, chapter_index, &CharCounter))
            .collect();
        let counts: Vec<usize> = runs.iter().map(|run| run.items.len()).collect();
        plan(&metrics, &counts, limit, 0, 0).into()
    }

    /// 记录提交次数的 sink，可以在某一波之后触发取消或返回错误。
    #[derive(Default)]
    pub(crate) struct RecordingSink {
        pub commits: Vec<Vec<Vec<ItemStatus>>>,
        /// 每次 on_item_done 时的已译条目数
        pub item_done: Vec<usize>,
        pub token: Option<CancellationToken>,
        pub cancel_at_commit: Option<usize>,
        pub fail_at_commit: Option<usize>,
    }

    #[async_trait]
    impl WaveSink for RecordingSink {
        async fn on_item_done(&mut self, chapters: &[ChapterRun]) -> AppResult<()> {
            self.item_done.push(
                chapters
                    .iter()
                    .map(|run| run.translated_count())
                    .sum(),
            );
            Ok(())
        }

        async fn on_wave_done(&mut self, chapters: &[ChapterRun]) -> AppResult<()> {
            self.commits.push(
                chapters
                    .iter()
                    .map(|run| run.items.iter().map(|item| item.st).collect())
                    .collect(),
            );
            if self.cancel_at_commit == Some(self.commits.len())
                && let Some(token) = &self.token
            {
                token.cancel();
            }
            if self.fail_at_commit == Some(self.commits.len()) {
                return Err(AppError::Internal(anyhow::anyhow!("sink failed")));
            }
            Ok(())
        }
    }

    /// 多章夹具：每章由这些段落组成。
    pub(crate) fn runs(texts_per_chapter: &[&[&str]]) -> Vec<ChapterRun> {
        texts_per_chapter
            .iter()
            .map(|texts| chapter_run(texts))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{
        FakeCompleter, RecordingSink, echo_response, parse_request, plan_queue, runs,
    };
    use super::*;
    use crate::pipelines::jsonl_window::state::test_support::chapter_run;

    fn templates<'a>(params: &'a JsonlWindowParams) -> PromptTemplates<'a> {
        PromptTemplates::new(params, "中文")
    }

    #[tokio::test]
    async fn execute_chunk_sends_glossary_context_and_markup_samples_and_aligns_echo() {
        let run = chapter_run(&["前文", "<em>セラ</em>は笑った", "後文"]);
        let params = JsonlWindowParams::default();
        let templates = templates(&params);
        let glossary = CompiledGlossary::compile(&[
            crate::pipelines::jsonl_window::glossary::GlossaryEntry::new(
                "セラ",
                "赛拉",
                "女性角色",
            ),
            crate::pipelines::jsonl_window::glossary::GlossaryEntry::new("出てこない", "x", ""),
        ]);
        let chunk = Chunk {
            chapter_index: 0,
            item_indexes: vec![1],
            precedings: vec![0],
            followings: vec![2],
            retry_count: 0,
        };
        let completer = FakeCompleter::echo();

        let result = execute_chunk(
            &completer,
            &templates,
            &run,
            &glossary,
            &chunk,
            &CancellationToken::new(),
        )
        .await
        .expect("execute");

        assert_eq!(result.translations, vec![Some("译｜セラは笑った".into())]);
        let calls = completer.calls.lock().expect("calls");
        let (system, user) = &calls[0];
        assert!(system.starts_with("你是一名小说译者。"));
        assert!(user.contains("【前文参考】"), "user:\n{user}");
        assert!(user.contains("【后文参考】"));
        assert!(
            user.contains("セラ -> 赛拉 #女性角色"),
            "块内原文命中的术语进入提示词"
        );
        assert!(
            !user.contains("出てこない -> x"),
            "没有命中的术语不进入提示词"
        );
        assert!(
            user.contains("<em>\n</em>"),
            "行内标记作为原样保留的示例列出"
        );
        assert!(user.ends_with("```jsonline\n{\"id\":0,\"text\":\"<em>セラ</em>は笑った\"}\n```"));
    }

    #[tokio::test]
    async fn run_waves_translates_everything_in_one_wave_when_all_requests_succeed() {
        let mut chapters = runs(&[&["あ", "い", "う"], &["え"]]);
        let queue = plan_queue(&chapters, 10);
        let completer = FakeCompleter::echo();
        let params = JsonlWindowParams::default();
        let mut sink = RecordingSink::default();

        let outcome = run_waves(
            &mut chapters,
            queue,
            &completer,
            &templates(&params),
            &CompiledGlossary::compile(&[]),
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect("run");

        assert_eq!(
            outcome,
            RunOutcome {
                stats: RunStats {
                    requests: 2,
                    invalid_responses: 0,
                    waves: 1
                },
                cancelled: false
            }
        );
        assert!(chapters.iter().all(ChapterRun::is_complete));
        assert_eq!(chapters[0].items[1].dst, "译｜い");
        assert_eq!(completer.call_count(), 2);
    }

    #[test]
    fn wave_size_tracks_concurrency_within_bounds() {
        assert_eq!(wave_size(0), 16, "并发为 0 当作 1");
        assert_eq!(wave_size(1), 16, "下限 16");
        assert_eq!(wave_size(4), 32);
        assert_eq!(wave_size(8), 64);
        assert_eq!(wave_size(16), 64, "上限 64");
    }

    #[tokio::test]
    async fn a_long_queue_is_committed_in_bounded_waves() {
        // 并发 1 时每波 16 块：40 块的队列分成 16 / 16 / 8 三波，每波结束落盘一次（16 / 32 / 40 条）；
        // 进度则每个请求返回就上报一次（40 次，逐条递增），不必等到波结束
        let texts: Vec<String> = (0..40).map(|n| format!("文{n}")).collect();
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let mut chapters = runs(&[refs.as_slice()]);
        // 预算 1 个字符：每条都「超大」，一条一块
        let queue = plan_queue(&chapters, 1);
        assert_eq!(queue.len(), 40, "一条一块");
        let completer = FakeCompleter::echo();
        let params = JsonlWindowParams {
            concurrency: 1,
            ..JsonlWindowParams::default()
        };
        let mut sink = RecordingSink::default();

        let outcome = run_waves(
            &mut chapters,
            queue,
            &completer,
            &templates(&params),
            &CompiledGlossary::compile(&[]),
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect("run");

        assert_eq!(outcome.stats.waves, 3);
        assert_eq!(completer.call_count(), 40);
        assert!(chapters.iter().all(ChapterRun::is_complete));
        let translated_after_each_wave: Vec<usize> = sink
            .commits
            .iter()
            .map(|commit| {
                commit
                    .iter()
                    .flatten()
                    .filter(|st| **st == ItemStatus::Translated)
                    .count()
            })
            .collect();
        assert_eq!(translated_after_each_wave, [16, 32, 40]);
        assert_eq!(
            sink.item_done,
            (1..=40).collect::<Vec<_>>(),
            "每个请求返回后都上报一次进度，而不是每波一次"
        );
    }

    #[tokio::test]
    async fn invalid_multi_item_chunks_are_halved_until_single_items_succeed() {
        let mut chapters = runs(&[&["あ", "い", "う", "え"]]);
        let queue = plan_queue(&chapters, 10);
        // 多条的请求一律返回无效内容，单条的才正常回显
        let completer = FakeCompleter::with(|_, _, user| {
            if parse_request(user).len() > 1 {
                Ok("読めません".into())
            } else {
                Ok(echo_response(user))
            }
        });
        let params = JsonlWindowParams {
            concurrency: 1,
            ..JsonlWindowParams::default()
        };
        let mut sink = RecordingSink::default();

        let outcome = run_waves(
            &mut chapters,
            queue,
            &completer,
            &templates(&params),
            &CompiledGlossary::compile(&[]),
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect("run");

        assert_eq!(
            outcome.stats,
            RunStats {
                requests: 7,
                invalid_responses: 3,
                waves: 3
            },
            "4 → 2+2 → 1×1×1×1"
        );
        assert!(chapters[0].is_complete(), "逐条之后全部译出");
    }

    #[tokio::test]
    async fn an_item_that_never_gets_a_translation_ends_as_failed_without_blocking_others() {
        let mut chapters = runs(&[&["壊れた", "よい"]]);
        let queue = plan_queue(&chapters, 10);
        // 对「壊れた」这一条始终不给译文，其余正常
        let completer = FakeCompleter::with(|_, _, user| {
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
        let params = JsonlWindowParams {
            concurrency: 1,
            ..JsonlWindowParams::default()
        };

        let outcome = run_waves(
            &mut chapters,
            queue,
            &completer,
            &templates(&params),
            &CompiledGlossary::compile(&[]),
            &CancellationToken::new(),
            &mut RecordingSink::default(),
        )
        .await
        .expect("run");

        assert_eq!(outcome.stats.requests, 3, "整块一次 + 单条两次");
        assert_eq!(chapters[0].items[0].st, ItemStatus::Failed);
        assert_eq!(chapters[0].items[1].st, ItemStatus::Translated);
        assert_eq!(chapters[0].items[1].dst, "译｜よい");
        assert!(!chapters[0].is_complete());
    }

    #[tokio::test]
    async fn cancelled_request_stops_sending_and_reports_a_cancelled_run() {
        let mut chapters = runs(&[&["あ", "い", "う"]]);
        let queue = plan_queue(&chapters, 1);
        let token = CancellationToken::new();
        let trigger = token.clone();
        // 第一个请求进行中时任务被取消：LlmClient 丢弃请求并返回 Cancelled
        let completer = FakeCompleter::with(move |_, _, _| {
            trigger.cancel();
            Err(CompleteError::Cancelled)
        });
        let params = JsonlWindowParams {
            concurrency: 1,
            ..JsonlWindowParams::default()
        };

        let outcome = run_waves(
            &mut chapters,
            queue,
            &completer,
            &templates(&params),
            &CompiledGlossary::compile(&[]),
            &token,
            &mut RecordingSink::default(),
        )
        .await
        .expect("a cancelled run is not an error");

        assert!(outcome.cancelled);
        assert_eq!(completer.call_count(), 1, "取消后不再发出请求");
        assert_eq!(outcome.stats.requests, 0);
    }

    #[tokio::test]
    async fn incomplete_output_is_treated_like_invalid_content_and_retried() {
        let mut chapters = runs(&[&["あ", "い"]]);
        let queue = plan_queue(&chapters, 10);
        // 第一次输出被截断，之后正常
        let completer = FakeCompleter::with(|call, _, user| {
            if call == 0 {
                Err(CompleteError::Incomplete("finish_reason=length".into()))
            } else {
                Ok(echo_response(user))
            }
        });
        let params = JsonlWindowParams {
            concurrency: 1,
            ..JsonlWindowParams::default()
        };

        let outcome = run_waves(
            &mut chapters,
            queue,
            &completer,
            &templates(&params),
            &CompiledGlossary::compile(&[]),
            &CancellationToken::new(),
            &mut RecordingSink::default(),
        )
        .await
        .expect("run");

        assert_eq!(outcome.stats.invalid_responses, 1);
        assert_eq!(outcome.stats.waves, 2);
        assert!(chapters[0].is_complete());
    }

    #[tokio::test]
    async fn transport_failure_aborts_the_run_after_committing_the_wave() {
        let mut chapters = runs(&[&["あ", "い"]]);
        let queue = plan_queue(&chapters, 1);
        let completer = FakeCompleter::with(|call, _, user| {
            if call == 0 {
                Err(CompleteError::Transport("status=503".into()))
            } else {
                Ok(echo_response(user))
            }
        });
        let params = JsonlWindowParams {
            concurrency: 1,
            ..JsonlWindowParams::default()
        };
        let mut sink = RecordingSink::default();

        let err = run_waves(
            &mut chapters,
            queue,
            &completer,
            &templates(&params),
            &CompiledGlossary::compile(&[]),
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect_err("transport failure must abort");

        assert!(matches!(err, AppError::Internal(_)), "got {err:?}");
        assert!(crate::test_support::internal_message(&err).contains("status=503"));
        assert_eq!(
            completer.call_count(),
            1,
            "撞上传输层错误后不再发出同一波里的其他请求"
        );
        assert_eq!(sink.commits.len(), 1, "中止之前先提交这一波");
        assert!(
            chapters[0]
                .items
                .iter()
                .all(|item| item.st == ItemStatus::None),
            "没有拿到结果的条目保持待译，下次运行继续"
        );
    }

    #[tokio::test]
    async fn cancellation_stops_dispatching_but_keeps_finished_translations() {
        let mut chapters = runs(&[&["あ", "い", "う"]]);
        let queue = plan_queue(&chapters, 1);
        let token = CancellationToken::new();
        let completer = {
            let token = token.clone();
            FakeCompleter::with(move |call, _, user| {
                if call == 0 {
                    token.cancel();
                }
                Ok(echo_response(user))
            })
        };
        let params = JsonlWindowParams {
            concurrency: 1,
            ..JsonlWindowParams::default()
        };
        let mut sink = RecordingSink::default();

        let outcome = run_waves(
            &mut chapters,
            queue,
            &completer,
            &templates(&params),
            &CompiledGlossary::compile(&[]),
            &token,
            &mut sink,
        )
        .await
        .expect("cancel is not an error");

        assert!(outcome.cancelled);
        assert_eq!(outcome.stats.requests, 1, "在途请求返回后不再派发");
        assert_eq!(chapters[0].items[0].st, ItemStatus::Translated);
        assert_eq!(chapters[0].items[1].st, ItemStatus::None);
        assert_eq!(chapters[0].items[2].st, ItemStatus::None);
    }

    #[tokio::test]
    async fn pre_cancelled_run_does_nothing_and_sink_errors_abort() {
        let mut chapters = runs(&[&["あ"]]);
        let queue = plan_queue(&chapters, 10);
        let token = CancellationToken::new();
        token.cancel();
        let completer = FakeCompleter::echo();
        let params = JsonlWindowParams::default();
        let outcome = run_waves(
            &mut chapters,
            queue.clone(),
            &completer,
            &templates(&params),
            &CompiledGlossary::compile(&[]),
            &token,
            &mut RecordingSink::default(),
        )
        .await
        .expect("run");
        assert!(outcome.cancelled);
        assert_eq!(completer.call_count(), 0);
        assert_eq!(outcome.stats.waves, 0);

        let mut sink = RecordingSink {
            fail_at_commit: Some(1),
            ..RecordingSink::default()
        };
        let err = run_waves(
            &mut chapters,
            queue.clone(),
            &completer,
            &templates(&params),
            &CompiledGlossary::compile(&[]),
            &CancellationToken::new(),
            &mut sink,
        )
        .await
        .expect_err("sink failure must propagate");
        assert!(crate::test_support::internal_message(&err).contains("sink failed"));
        assert_eq!(completer.call_count(), 1, "提交失败之后不再进入下一波");
    }

    #[tokio::test]
    async fn already_translated_items_are_never_requested_again() {
        let mut chapters = runs(&[&["あ", "い", "う"]]);
        chapters[0].items[1].st = ItemStatus::Translated;
        chapters[0].items[1].dst = "既存訳文".into();
        let queue = plan_queue(&chapters, 1);
        let completer = FakeCompleter::echo();

        run_waves(
            &mut chapters,
            queue,
            &completer,
            &templates(&JsonlWindowParams::default()),
            &CompiledGlossary::compile(&[]),
            &CancellationToken::new(),
            &mut RecordingSink::default(),
        )
        .await
        .expect("run");

        assert_eq!(completer.call_count(), 2);
        assert_eq!(chapters[0].items[1].dst, "既存訳文", "续跑时保留已有译文");
        assert!(chapters[0].is_complete());
    }
}
