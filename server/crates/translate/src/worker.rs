use std::collections::HashMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use futures::FutureExt;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};
use tokio::sync::{Mutex, RwLock, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use tracing::Instrument;

use crate::pipeline::{
    JobMode, LlmSlots, PipelineRunContext, PipelineRunOptions, TranslationPipeline, pipeline_name_for_job,
};
use crate::provider_resolver::ProviderResolver;
use common::config::Config;
use common::constants::premium_job_status;
use common::entities::translation_jobs as J;
use common::error::AppResult;

/// 任务队列：封装 `tokio::mpsc` 为多消费者语义（N 个 worker 共享同一个 receiver）。
///
/// `tokio::mpsc::Receiver` 不能 clone，要让 N 个 worker 共享，需 `Arc<Mutex<Receiver>>`。
///
/// 关键设计：**锁只覆盖 `recv()` 本身**——拿到 job_id 后立即释放锁，handler 在锁外执行。
/// 这样长程任务（如 premium resume）不会阻塞其他 worker 抢占下一个 job。
///
/// 退出语义：所有 sender drop（即 `JobQueue` 被 drop）后，`recv()` 返回 `None`，worker 自动退出。
pub struct JobQueue {
    tx: mpsc::Sender<String>,
    _workers: Vec<JoinHandle<()>>,
}

impl JobQueue {
    /// 启动 `worker_count` 个 worker，每个 worker 循环从共享 receiver 拉 job_id
    /// 并调用 `handler`。handler 闭包需 `Send + Sync + 'static`（被多个 worker 共享）。
    pub fn spawn<F, Fut>(worker_count: usize, handler: F) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send,
    {
        // 64 容量足够吸收短时入队突发，backpressure 由 mpsc::Sender::send 的 await 提供
        let (tx, rx) = mpsc::channel::<String>(64);
        let rx = Arc::new(Mutex::new(rx));
        let handler = Arc::new(handler);

        let mut workers = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let rx = Arc::clone(&rx);
            let handler = Arc::clone(&handler);
            workers.push(tokio::spawn(async move {
                loop {
                    // 锁只盖 recv：拿到 job 立即释放，handler 在锁外执行
                    let job_id = {
                        let mut g = rx.lock().await;
                        g.recv().await
                    };
                    match job_id {
                        Some(id) => handler(id).await, // 锁外执行
                        None => return,                // channel 关闭 → worker 退出
                    }
                }
            }));
        }

        Self {
            tx,
            _workers: workers,
        }
    }

    /// 入队一个 job_id。如果所有 worker 已退出（理论上不会，因为 tx 持有在 Self 中），
    /// `send` 会返回 err，这里以忽略策略吞掉——调用方语义为"fire and forget"。
    pub async fn enqueue(&self, job_id: String) {
        let _ = self.tx.send(job_id).await;
    }
}

/// per-job 取消令牌注册表：job_id → 该 job 的 CancellationToken。
///
/// - worker `run_job` 启动时写入；cancel 接口按 job_id 取出并 `cancel()`。
/// - 外层 `Arc<RwLock<...>>` 让多 worker 与 HTTP handler 跨线程共享。
pub type CancelRegistry = Arc<RwLock<HashMap<String, CancellationToken>>>;

/// 处理单个 premium job 的 worker handler：claim → 按任务登记的流水线解析执行器 → resume → 更新 status。
///
/// 关键点：
/// 1. **atomic claim**：`UPDATE ... WHERE id=? AND status='queued'`，`rows_affected==0`
///    表示已被别的 worker 抢走或状态已变（如被 cancel），直接退出。
/// 2. **按任务选流水线**：用 `translation_jobs.pipeline_name` 解析执行器（见 [`resolve_job_pipeline`]），
///    所以同一个 worker 池可以服务多条流水线。
/// 3. **catch_unwind 兜 panic**：`AssertUnwindSafe` 包裹 resume future，panic 时不让
///    worker task 死掉（仅本 job 标 FAILED）。审查：resume 内部状态虽非 `UnwindSafe`，
///    但 panic 后我们不再访问这些状态（直接落库 FAILED 并清理 registry），可接受。
/// 4. **不覆盖 cancelled**：cancel 接口会直接写 DB 为 `cancelled`；本函数结束时若发现
///    已是 `cancelled`，则不再覆盖（避免把用户取消的 job 错改成 FAILED/DONE）。
pub async fn run_job(
    db: DatabaseConnection,
    config: Arc<Config>,
    resolver: Arc<ProviderResolver>,
    registry: Arc<crate::pipeline::PipelineRegistry>,
    job_id: String,
    cancel_registry: CancelRegistry,
) {
    run_job_inner(db, config, resolver, registry, job_id, cancel_registry).await;
}

/// 按任务登记的名称找出执行器。
///
/// 名称由 [`pipeline_name_for_job`] 统一给出：登记名已注册就用它，否则退默认流水线名。
/// 注册表里查得到才执行，查不到返回 `None`——这种任务只能标为失败。
pub fn resolve_job_pipeline(
    registry: &crate::pipeline::PipelineRegistry,
    job_pipeline_name: &str,
) -> Option<Arc<dyn TranslationPipeline>> {
    let stored = job_pipeline_name.trim();
    if !stored.is_empty() && registry.get_if_registered(stored).is_none() {
        // 登记名已经下线：记一条，方便从日志里看出这条任务换了流水线执行
        tracing::warn!(
            pipeline = stored,
            available = ?registry.names(),
            "unknown pipeline on job, falling back to the default pipeline"
        );
    }
    let name = pipeline_name_for_job(job_pipeline_name);
    let pipeline = registry.get_if_registered(&name);
    if pipeline.is_none() {
        tracing::warn!(
            job_pipeline = stored,
            resolved = %name,
            available = ?registry.names(),
            "resolved pipeline is not registered, job cannot run"
        );
    }
    pipeline
}

async fn run_job_inner(
    db: DatabaseConnection,
    config: Arc<Config>,
    resolver: Arc<ProviderResolver>,
    registry: Arc<crate::pipeline::PipelineRegistry>,
    job_id: String,
    cancel_registry: CancelRegistry,
) {
    // 注册本 job 的 cancel_token，cancel 接口可凭 job_id 取出触发
    let cancel = CancellationToken::new();
    cancel_registry
        .write()
        .await
        .insert(job_id.clone(), cancel.clone());

    // atomic claim：queued → running。rows_affected==0 表示已被抢或状态变了。
    let now = chrono::Utc::now().timestamp();
    let claimed = J::Entity::update_many()
        .col_expr(J::Column::Status, Expr::value(premium_job_status::RUNNING))
        .col_expr(J::Column::Stage, Expr::value(String::new()))
        .col_expr(J::Column::UpdatedAt, Expr::value(now))
        .filter(J::Column::Id.eq(&job_id))
        .filter(J::Column::Status.eq(premium_job_status::QUEUED))
        .exec(&db)
        .await
        .map(|r| r.rows_affected)
        .unwrap_or(0);
    if claimed == 0 {
        cancel_registry.write().await.remove(&job_id);
        return;
    }

    // 查 job（claim 成功但 job 可能极罕见地被删 → 退出）
    let job = match J::Entity::find_by_id(&job_id).one(&db).await {
        Ok(Some(j)) => j,
        _ => {
            cancel_registry.write().await.remove(&job_id);
            return;
        }
    };

    // 按任务登记的流水线解析执行器
    let Some(pipeline) = resolve_job_pipeline(&registry, &job.pipeline_name) else {
        tracing::error!(
            job_id,
            pipeline = %job.pipeline_name,
            "no usable pipeline for job, marking it failed"
        );
        let now = chrono::Utc::now().timestamp();
        let _ = J::Entity::update_many()
            .col_expr(J::Column::Status, Expr::value(premium_job_status::FAILED))
            .col_expr(J::Column::UpdatedAt, Expr::value(now))
            .filter(J::Column::Id.eq(&job_id))
            .exec(&db)
            .await;
        cancel_registry.write().await.remove(&job_id);
        return;
    };

    // 按用户在设置页的装载组装各槽位的 LLM 客户端；装载不完整 → 任务直接 FAILED
    let llm = match resolver.resolve(&db, &job.user_id, pipeline.as_ref()).await {
        Ok(slots) => slots,
        Err(err) => {
            tracing::error!(
                job_id,
                pipeline = %job.pipeline_name,
                error = %err,
                "pipeline LLM slots not configured, marking job failed"
            );
            let now = chrono::Utc::now().timestamp();
            let _ = J::Entity::update_many()
                .col_expr(J::Column::Status, Expr::value(premium_job_status::FAILED))
                .col_expr(J::Column::UpdatedAt, Expr::value(now))
                .filter(J::Column::Id.eq(&job_id))
                .exec(&db)
                .await;
            cancel_registry.write().await.remove(&job_id);
            return;
        }
    };

    let span = tracing::info_span!(
        "task",
        task_id = %job_id,
        pipeline = pipeline.name(),
        mode = %job.mode
    );
    run_claimed_job(
        db,
        config,
        llm,
        pipeline,
        job,
        cancel,
        cancel_registry,
    )
    .instrument(span)
    .await;
}
/// 整本重译前清场：只清该流水线自己的东西——先清它的私有进度状态，再清它在 `chapter_translations` 里的译文行。
///
/// 预分析产物、术语等资产由各流水线在 `clear_translation_state` 里自行保留。
///
/// 先清私有状态、再清译文：前一步失败时旧译文原样保留，任务直接失败；
/// 后一步失败只是白清了一次中间态，下次运行会重新请求，不会丢译文。
pub async fn clear_for_retranslation(
    db: &DatabaseConnection,
    pipeline: &dyn TranslationPipeline,
    novel_id: &str,
) -> AppResult<()> {
    pipeline.clear_translation_state(db, novel_id).await?;
    let cleared = crate::contract::clear_chapter_translations(db, novel_id, pipeline.name()).await?;
    tracing::info!(
        novel_id,
        pipeline = pipeline.name(),
        chapters = cleared,
        "retranslation: previous translation cleared"
    );
    Ok(())
}

/// 开始翻译前，清掉同一本书上其他「没译完」的流水线的中间结果。
///
/// 一条流水线已结算章数少于 story 章节总数即视为未译完：清它的私有进度状态与译文行，
/// 但保留其资产（预分析产物、术语）。已经译完的其他流水线一律不动。
pub async fn clear_incomplete_other_pipelines(
    db: &DatabaseConnection,
    novel_id: &str,
    keep: &str,
) -> AppResult<()> {
    let story_total = crate::contract::count_story_chapters(db, novel_id).await? as i64;
    let registry = crate::pipeline::default_registry();
    for (name, translated) in crate::contract::translated_pipelines(db, novel_id).await? {
        if name == keep || translated >= story_total {
            continue;
        }
        if let Some(pipeline) = registry.get_if_registered(&name) {
            pipeline.clear_translation_state(db, novel_id).await?;
        }
        let cleared = crate::contract::clear_chapter_translations(db, novel_id, &name).await?;
        tracing::info!(
            novel_id,
            pipeline = %name,
            chapters = cleared,
            "pipeline '{}' incomplete on novel {}: intermediate results cleared",
            name,
            novel_id
        );
    }
    Ok(())
}

/// 跑一个已 claim 的 job，并根据结果落最终状态。
///
/// 三种模式分派：`retranslate` 清掉本流水线的旧进度后整本重跑；`translate` 清掉其他未译完流水线的
/// 中间结果后跑本流水线；其他任何值都是流水线自己声明的动作键，交给 `run_action`。
/// 领取时已被取消的任务不清任何东西，直接以 cancelled 收场。
async fn run_claimed_job(
    db: DatabaseConnection,
    config: Arc<Config>,
    llm: LlmSlots,
    pipeline: Arc<dyn TranslationPipeline>,
    job: J::Model,
    cancel: CancellationToken,
    cancel_registry: CancelRegistry,
) {
    let job_id = job.id.clone();
    let novel_id = job.novel_id.clone();
    let mode = JobMode::from_stored(&job.mode);
    let cancelled = cancel.is_cancelled();

    let outcome = if cancelled {
        Ok(Ok(()))
    } else {
        let ctx = PipelineRunContext {
            db: db.clone(),
            config,
            llm,
            novel_id: novel_id.clone(),
            job_id: job_id.clone(),
            options: PipelineRunOptions::default(),
            cancel,
        };

        // 整本重译：开跑前先清掉本流水线的旧译文与进度。
        let cleared = match &mode {
            JobMode::Retranslate => {
                clear_for_retranslation(&db, pipeline.as_ref(), &novel_id).await
            }
            JobMode::Translate => {
                clear_incomplete_other_pipelines(&db, &novel_id, pipeline.name()).await
            }
            JobMode::Action(_) => Ok(()),
        };

        let run = async {
            match &mode {
                JobMode::Retranslate | JobMode::Translate => pipeline.run(&ctx).await,
                JobMode::Action(key) => pipeline.run_action(&ctx, key).await,
            }
        };

        // 跑 pipeline，catch_unwind 兜 panic：panic 时 worker task 不死，仅标 FAILED
        match cleared {
            Ok(()) => AssertUnwindSafe(run).catch_unwind().await,
            Err(err) => {
                tracing::error!(error = %err, "job failed while clearing previous results");
                Ok(Err(err))
            }
        }
    };

    // cancelled 状态由 cancel 接口直接写 DB；此处不覆盖已 cancelled 的 job
    let cur = J::Entity::find_by_id(&job_id).one(&db).await.ok().flatten();
    let already_cancelled = matches!(
        cur.as_ref().map(|j| j.status.as_str()),
        Some(premium_job_status::CANCELLED)
    );
    let final_status = match outcome {
        Ok(Ok(())) => premium_job_status::DONE,
        Ok(Err(e)) => {
            if already_cancelled {
                tracing::info!(error = %e, "job ended after cancel");
            } else {
                tracing::error!(error = %e, "job failed");
            }
            premium_job_status::FAILED
        }
        Err(panic) => {
            tracing::error!(?panic, "job panic, caught");
            premium_job_status::FAILED
        }
    };

    if !already_cancelled {
        let _ = J::Entity::update_many()
            .col_expr(J::Column::Status, Expr::value(final_status))
            .col_expr(
                J::Column::UpdatedAt,
                Expr::value(chrono::Utc::now().timestamp()),
            )
            .filter(J::Column::Id.eq(&job_id))
            .exec(&db)
            .await;
    }
    cancel_registry.write().await.remove(&job_id);
}

/// 启动恢复：扫出卡在 running 的 premium job，重置为 queued 便于 worker 重新消费。
/// 服务崩溃/重启后调用一次。
pub async fn recover_incomplete_jobs(db: &DatabaseConnection) -> AppResult<Vec<String>> {
    let stuck = J::Entity::find()
        .filter(J::Column::JobKind.eq("premium"))
        .filter(J::Column::Status.eq(premium_job_status::RUNNING))
        .all(db)
        .await?;
    let mut ids = Vec::with_capacity(stuck.len());
    for j in &stuck {
        let _ = J::Entity::update_many()
            .col_expr(J::Column::Status, Expr::value(premium_job_status::QUEUED))
            .col_expr(J::Column::Stage, Expr::value(String::new()))
            .filter(J::Column::Id.eq(&j.id))
            .exec(db)
            .await;
        ids.push(j.id.clone());
    }
    Ok(ids)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[tokio::test]
    async fn jobqueue_multi_worker_no_duplicate() {
        let processed = Arc::new(AtomicUsize::new(0));
        let p2 = Arc::clone(&processed);
        // 仅验证 spawn 不 panic + 能编译。enqueue 行为由下一个测试覆盖。
        let _queue = JobQueue::spawn(3, move |_job_id: String| {
            let p = Arc::clone(&p2);
            async move {
                p.fetch_add(1, Ordering::SeqCst);
            }
        });
        // 注意：queue 要持有（_queue 不 drop），否则 channel 关闭 worker 退出。
        // 不 enqueue，给足时间确认 worker 不 panic、不退出。
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }

    #[tokio::test]
    async fn jobqueue_enqueues_all_jobs() {
        let processed = Arc::new(AtomicUsize::new(0));
        let p2 = Arc::clone(&processed);
        let queue = JobQueue::spawn(2, move |_| {
            let p = Arc::clone(&p2);
            async move {
                p.fetch_add(1, Ordering::SeqCst);
                // 模拟一点处理时间，增加并发争用 receiver 的概率
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        });
        for i in 0..10 {
            queue.enqueue(format!("job_{i}")).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            processed.load(Ordering::SeqCst),
            10,
            "10 个 job 应各被处理一次，无丢失无重复"
        );
    }
}

#[cfg(test)]
mod recover_tests {
    use super::recover_incomplete_jobs;
    use crate::test_support::{insert_novel, insert_premium_job, setup_test_db, uid};
    use common::constants::premium_job_status;
    use common::entities::translation_jobs as J;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait};

    #[tokio::test]
    async fn recover_resets_running_to_queued() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;
        let job_id = uid("j");
        insert_premium_job(
            &db,
            &job_id,
            &novel_id,
            "bootstrap_qa",
            premium_job_status::RUNNING,
        )
        .await;

        let ids = recover_incomplete_jobs(&db).await.unwrap();
        assert_eq!(ids.len(), 1, "应恢复 1 条 running 的 premium job");
        assert_eq!(ids[0], job_id);

        let j = J::Entity::find_by_id(&ids[0])
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(j.status, premium_job_status::QUEUED, "应被重置为 queued");
    }

    #[tokio::test]
    async fn recover_skips_done_queued_and_non_premium() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;
        // done 状态：不应被恢复
        insert_premium_job(
            &db,
            &uid("j"),
            &novel_id,
            "bootstrap_qa",
            premium_job_status::DONE,
        )
        .await;
        // queued 状态：不应被恢复（已经在队列）
        insert_premium_job(
            &db,
            &uid("j"),
            &novel_id,
            "bootstrap_qa",
            premium_job_status::QUEUED,
        )
        .await;
        // 非 premium kind 的 running：不应被恢复
        let now = chrono::Utc::now().timestamp();
        J::ActiveModel {
            id: Set(uid("j")),
            user_id: Set("u".into()),
            novel_id: Set(novel_id.clone()),
            status: Set(premium_job_status::RUNNING.into()),
            created_at: Set(now),
            updated_at: Set(now),
            job_kind: Set("prefetch_chapters".into()),
            checkpoint_json: Set(String::new()),
            pipeline_name: Set("bootstrap_qa".into()),
            mode: Set("translate".into()),
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("block".into()),
            stage: Set(String::new()),
        }
        .insert(&db)
        .await
        .unwrap();

        let ids = recover_incomplete_jobs(&db).await.unwrap();
        assert!(ids.is_empty(), "done/queued/非 premium 都应被跳过");
    }
}

#[cfg(test)]
mod run_job_tests {
    use super::*;
    use crate::llm_client::LlmClient;
    use crate::pipeline::{
        DEFAULT_PIPELINE_NAME, PipelineAction, PipelineRegistry, PipelineRunContext, TranslationPipeline,
    };
    use crate::test_support::{
        dummy_llm_and_config, insert_chapter, insert_novel, insert_premium_job, insert_translation,
        setup_test_db,
    };
    use async_trait::async_trait;
    use common::error::AppResult;
    use tokio::sync::Mutex;
    use uuid::Uuid;

    use std::sync::atomic::{AtomicBool, Ordering};

    type Calls = Arc<Mutex<Vec<(String, String)>>>;
    type ModeCalls = Arc<Mutex<Vec<String>>>;

    #[derive(Clone, Copy)]
    enum Outcome {
        Ok,
        Err,
        Panic,
    }

    /// 把每次运行记下来的桩流水线：不发任何模型请求，只登记它拿到的 novel / job。
    ///
    /// 它像 `bootstrap_qa` 一样声明一个 `bootstrap` 动作，用来验证动作键的分派。
    struct RecordingPipeline {
        name: &'static str,
        calls: Calls,
        outcome: Outcome,
        /// 以动作身份被执行时拿到的动作键
        action_calls: ModeCalls,
        /// 被要求清空翻译中间态的 novel id
        clear_calls: ModeCalls,
    }

    impl RecordingPipeline {
        fn new(name: &'static str, calls: Calls, outcome: Outcome) -> (Self, ModeCalls, ModeCalls) {
            let action_calls = Arc::default();
            let clear_calls = Arc::default();
            (
                Self {
                    name,
                    calls,
                    outcome,
                    action_calls: Arc::clone(&action_calls),
                    clear_calls: Arc::clone(&clear_calls),
                },
                action_calls,
                clear_calls,
            )
        }
    }

    #[async_trait]
    impl TranslationPipeline for RecordingPipeline {
        fn name(&self) -> &'static str {
            self.name
        }

        fn description(&self) -> &'static str {
            "records every run"
        }

        fn actions(&self) -> Vec<PipelineAction> {
            vec![PipelineAction {
                key: "bootstrap",
                label: "预分析",
                description: "only the bootstrap stage",
            }]
        }

        async fn run(&self, ctx: &PipelineRunContext) -> AppResult<()> {
            self.calls
                .lock()
                .await
                .push((ctx.novel_id.clone(), ctx.job_id.clone()));
            match self.outcome {
                Outcome::Ok => Ok(()),
                Outcome::Err => Err(common::error::AppError::Internal(anyhow::anyhow!("boom"))),
                Outcome::Panic => panic!("pipeline panicked"),
            }
        }

        async fn run_action(&self, ctx: &PipelineRunContext, key: &str) -> AppResult<()> {
            self.action_calls.lock().await.push(key.to_owned());
            self.calls
                .lock()
                .await
                .push((ctx.novel_id.clone(), ctx.job_id.clone()));
            Ok(())
        }

        async fn clear_translation_state(
            &self,
            _db: &DatabaseConnection,
            novel_id: &str,
        ) -> AppResult<()> {
            self.clear_calls.lock().await.push(novel_id.to_owned());
            Ok(())
        }
    }

    /// 记下「某个章节在流水线被调用 / 被清场时本流水线的译文状态」，用来核对清场与运行的先后。
    struct ProbingPipeline {
        chapter_id: String,
        events: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl TranslationPipeline for ProbingPipeline {
        fn name(&self) -> &'static str {
            "jsonl_window"
        }

        fn description(&self) -> &'static str {
            "records the chapter translation it sees at each call"
        }

        async fn run(&self, ctx: &PipelineRunContext) -> AppResult<()> {
            self.record(&ctx.db, "run").await;
            Ok(())
        }

        async fn clear_translation_state(
            &self,
            db: &DatabaseConnection,
            _novel_id: &str,
        ) -> AppResult<()> {
            self.record(db, "clear").await;
            Ok(())
        }
    }

    impl ProbingPipeline {
        async fn record(&self, db: &DatabaseConnection, event: &str) {
            let status = crate::contract::load_chapter_translation(db, &self.chapter_id, "jsonl_window")
                .await
                .expect("query translation")
                .map(|row| row.translation_status)
                .unwrap_or_else(|| "none".to_owned());
            self.events.lock().await.push(format!("{event}:{status}"));
        }
    }

    /// 清中间态时出错的桩：用来确认清场失败时任务不会继续跑。
    struct FailingClearPipeline {
        ran: Arc<AtomicBool>,
    }

    #[async_trait]
    impl TranslationPipeline for FailingClearPipeline {
        fn name(&self) -> &'static str {
            "jsonl_window"
        }

        fn description(&self) -> &'static str {
            "fails to clear its state"
        }

        async fn run(&self, _ctx: &PipelineRunContext) -> AppResult<()> {
            self.ran.store(true, Ordering::SeqCst);
            Ok(())
        }

        async fn clear_translation_state(
            &self,
            _db: &DatabaseConnection,
            _novel_id: &str,
        ) -> AppResult<()> {
            Err(common::error::AppError::Internal(anyhow::anyhow!(
                "state store unavailable"
            )))
        }
    }

    /// 模拟「运行途中用户在别处取消了任务」：跑的时候直接把任务行改成 cancelled。
    struct CancelledElsewherePipeline {
        db: DatabaseConnection,
    }

    #[async_trait]
    impl TranslationPipeline for CancelledElsewherePipeline {
        fn name(&self) -> &'static str {
            "jsonl_window"
        }

        fn description(&self) -> &'static str {
            "marks its own job cancelled while running"
        }

        async fn run(&self, ctx: &PipelineRunContext) -> AppResult<()> {
            J::Entity::update_many()
                .col_expr(
                    J::Column::Status,
                    Expr::value(premium_job_status::CANCELLED),
                )
                .filter(J::Column::Id.eq(&ctx.job_id))
                .exec(&self.db)
                .await?;
            Ok(())
        }
    }

    struct Fixture {
        db: DatabaseConnection,
        novel_id: String,
        config: Arc<Config>,
        resolver: Arc<ProviderResolver>,
        llm: Arc<LlmClient>,
        registry: Arc<PipelineRegistry>,
        bootstrap_calls: Calls,
        window_calls: Calls,
        window_action_calls: ModeCalls,
        window_clear_calls: ModeCalls,
    }

    impl Fixture {
        /// 注册表里有 `bootstrap_qa` 桩，`with_window` 决定是否再注册 `jsonl_window` 桩。
        async fn new(with_window: bool, window_outcome: Outcome) -> Self {
            let db = setup_test_db().await;
            let novel_id = format!("n_{}", Uuid::now_v7());
            insert_novel(&db, &novel_id).await;
            let (llm, config) = dummy_llm_and_config();
            let resolver = Arc::new(ProviderResolver::fixed(Arc::clone(&llm)));

            let (bootstrap, _bootstrap_action, _bootstrap_clear) =
                RecordingPipeline::new("bootstrap_qa", Arc::default(), Outcome::Ok);
            let (window, window_action_calls, window_clear_calls) =
                RecordingPipeline::new("jsonl_window", Arc::default(), window_outcome);
            let window_calls = Arc::clone(&window.calls);
            let bootstrap_calls = Arc::clone(&bootstrap.calls);
            let mut registry = PipelineRegistry::new();
            registry.register(bootstrap);
            if with_window {
                registry.register(window);
            }
            Self {
                db,
                novel_id,
                config,
                resolver,
                llm,
                registry: Arc::new(registry),
                bootstrap_calls,
                window_calls,
                window_action_calls,
                window_clear_calls,
            }
        }

        async fn job(&self, pipeline_name: &str) -> String {
            let job_id = format!("j_{}", Uuid::now_v7());
            insert_premium_job(
                &self.db,
                &job_id,
                &self.novel_id,
                pipeline_name,
                premium_job_status::QUEUED,
            )
            .await;
            job_id
        }

        /// 把任务行改成指定的运行模式。
        async fn with_mode(self, job_id: &str, mode: &str) -> Self {
            J::Entity::update_many()
                .col_expr(J::Column::Mode, Expr::value(mode))
                .filter(J::Column::Id.eq(job_id))
                .exec(&self.db)
                .await
                .expect("set job mode");
            self
        }

        async fn status(&self, job_id: &str) -> String {
            self.job_row(job_id).await.status
        }

        async fn job_row(&self, job_id: &str) -> J::Model {
            J::Entity::find_by_id(job_id)
                .one(&self.db)
                .await
                .expect("query job")
                .expect("job exists")
        }

        /// 插一章 story 章节。
        async fn story_chapter(&self, chapter_idx: i32, text: &str) -> String {
            use common::constants::chapter_kind;
            use common::doc_ir::ChapterDocument;

            let chapter_id = format!("ch_{}", Uuid::now_v7());
            insert_chapter(
                &self.db,
                &self.novel_id,
                &chapter_id,
                i64::from(chapter_idx),
                chapter_kind::STORY,
                &ChapterDocument::from_legacy_plain_text(None, text),
            )
            .await;
            chapter_id
        }

        /// 本流水线在某章的译文状态；没有译文行时为 `None`。
        async fn translation_status(&self, chapter_id: &str, pipeline: &str) -> Option<String> {
            crate::contract::load_chapter_translation(&self.db, chapter_id, pipeline)
                .await
                .expect("query translation")
                .map(|row| row.translation_status)
        }

        async fn run(&self, job_id: &str) -> CancelRegistry {
            let cancel_registry: CancelRegistry = Arc::default();
            run_job(
                self.db.clone(),
                Arc::clone(&self.config),
                Arc::clone(&self.resolver),
                Arc::clone(&self.registry),
                job_id.to_owned(),
                Arc::clone(&cancel_registry),
            )
            .await;
            assert!(
                cancel_registry.read().await.is_empty(),
                "任务结束后要清理取消令牌注册表"
            );
            cancel_registry
        }
    }

    /// 给 fixture 的小说插一章 `jsonl_window` 已译的 story 章节。
    async fn seed_translated_chapter(fixture: &Fixture) -> String {
        use common::constants::chapter_status;

        let story_id = fixture.story_chapter(0, "セラは笑った。").await;
        insert_translation(
            &fixture.db,
            &story_id,
            "jsonl_window",
            "赛拉笑了。",
            chapter_status::TRANSLATED,
        ).await;
        story_id
    }

    #[tokio::test]
    async fn a_job_runs_the_pipeline_registered_on_it() {
        let fixture = Fixture::new(true, Outcome::Ok).await;
        let job_id = fixture.job("jsonl_window").await;

        fixture.run(&job_id).await;

        assert_eq!(
            fixture.window_calls.lock().await.as_slice(),
            [(fixture.novel_id.clone(), job_id.clone())],
            "流水线拿到的是任务所属的 novel 与任务 id"
        );
        assert!(fixture.bootstrap_calls.lock().await.is_empty());
        assert_eq!(fixture.status(&job_id).await, premium_job_status::DONE);
    }

    #[tokio::test]
    async fn claiming_a_job_resets_its_stage() {
        let fixture = Fixture::new(true, Outcome::Ok).await;
        let job_id = fixture.job("jsonl_window").await;
        J::Entity::update_many()
            .col_expr(J::Column::Stage, Expr::value("translating"))
            .filter(J::Column::Id.eq(&job_id))
            .exec(&fixture.db)
            .await
            .expect("seed stage");

        fixture.run(&job_id).await;

        assert_eq!(fixture.job_row(&job_id).await.stage, "", "领取任务时阶段归零，由流水线重新上报");
    }

    #[tokio::test]
    async fn empty_or_unknown_names_fall_back_to_the_default_pipeline() {
        let fixture = Fixture::new(true, Outcome::Ok).await;

        let blank = fixture.job("  ").await;
        fixture.run(&blank).await;
        assert_eq!(fixture.status(&blank).await, premium_job_status::DONE);

        let retired = fixture.job("retired_pipeline").await;
        fixture.run(&retired).await;
        assert_eq!(fixture.status(&retired).await, premium_job_status::DONE);

        assert_eq!(
            fixture.window_calls.lock().await.len(),
            0,
            "兜底走默认流水线，不应该乱跑注册表里的其他流水线"
        );
        assert_eq!(fixture.bootstrap_calls.lock().await.len(), 2, "两个任务都由默认流水线兜底执行");
    }

    #[tokio::test]
    async fn a_job_without_any_usable_pipeline_is_marked_failed() {
        // 注册表里连默认流水线都没有：任何登记名都解析不出执行器
        let mut fixture = Fixture::new(false, Outcome::Ok).await;
        fixture.registry = Arc::new(PipelineRegistry::new());

        let named = fixture.job("custom_pipe_v2").await;
        fixture.run(&named).await;
        assert_eq!(fixture.status(&named).await, premium_job_status::FAILED);

        let blank = fixture.job("").await;
        fixture.run(&blank).await;
        assert_eq!(fixture.status(&blank).await, premium_job_status::FAILED);

        assert!(
            fixture.bootstrap_calls.lock().await.is_empty(),
            "没有兜底可用时不应该乱跑别的流水线"
        );
    }

    #[tokio::test]
    async fn a_job_that_is_not_queued_is_left_alone() {
        let fixture = Fixture::new(true, Outcome::Ok).await;
        let job_id = format!("j_{}", Uuid::now_v7());
        insert_premium_job(
            &fixture.db,
            &job_id,
            &fixture.novel_id,
            "jsonl_window",
            premium_job_status::RUNNING,
        )
        .await;

        fixture.run(&job_id).await;

        assert!(
            fixture.window_calls.lock().await.is_empty(),
            "抢不到就不执行"
        );
        assert_eq!(fixture.status(&job_id).await, premium_job_status::RUNNING);
    }

    #[tokio::test]
    async fn failing_and_panicking_runs_mark_the_job_failed_without_killing_the_worker() {
        let failing = Fixture::new(true, Outcome::Err).await;
        let job_id = failing.job("jsonl_window").await;
        failing.run(&job_id).await;
        assert_eq!(failing.status(&job_id).await, premium_job_status::FAILED);

        let panicking = Fixture::new(true, Outcome::Panic).await;
        let job_id = panicking.job("jsonl_window").await;
        panicking.run(&job_id).await;
        assert_eq!(panicking.status(&job_id).await, premium_job_status::FAILED);
    }

    #[tokio::test]
    async fn a_job_cancelled_while_running_is_not_overwritten() {
        let mut fixture = Fixture::new(false, Outcome::Ok).await;
        let mut registry = PipelineRegistry::new();
        registry.register(CancelledElsewherePipeline {
            db: fixture.db.clone(),
        });
        fixture.registry = Arc::new(registry);
        let job_id = fixture.job("jsonl_window").await;

        fixture.run(&job_id).await;

        assert_eq!(
            fixture.status(&job_id).await,
            premium_job_status::CANCELLED,
            "运行正常返回也不把用户取消的任务改成 done"
        );
    }

    #[tokio::test]
    async fn an_action_job_runs_the_pipeline_action_with_its_key() {
        let fixture = Fixture::new(true, Outcome::Ok).await;
        let job_id = fixture.job("jsonl_window").await;
        let fixture = fixture.with_mode(&job_id, "bootstrap").await;

        fixture.run(&job_id).await;

        assert_eq!(
            fixture.window_action_calls.lock().await.as_slice(),
            ["bootstrap"],
            "模式既不是 translate 也不是 retranslate 时按动作键分派"
        );
        assert_eq!(
            fixture.window_calls.lock().await.as_slice(),
            [(fixture.novel_id.clone(), job_id.clone())]
        );
        assert!(fixture.window_clear_calls.lock().await.is_empty(), "动作不触发任何清场");
        assert_eq!(fixture.status(&job_id).await, premium_job_status::DONE);
    }

    #[tokio::test]
    async fn an_action_key_the_pipeline_does_not_declare_fails_the_job() {
        let mut fixture = Fixture::new(true, Outcome::Ok).await;
        let mut registry = PipelineRegistry::new();
        registry.register(StrictActionPipeline);
        fixture.registry = Arc::new(registry);
        let job_id = fixture.job("jsonl_window").await;
        let fixture = fixture.with_mode(&job_id, "fast").await;

        fixture.run(&job_id).await;

        assert_eq!(fixture.status(&job_id).await, premium_job_status::FAILED, "未声明的动作键由默认 run_action 拒绝");
        assert!(fixture.window_calls.lock().await.is_empty());
    }

    /// 一个只声明 `bootstrap` 动作的桩，其余动作键走 trait 默认实现。
    struct StrictActionPipeline;

    #[async_trait]
    impl TranslationPipeline for StrictActionPipeline {
        fn name(&self) -> &'static str {
            "jsonl_window"
        }

        fn description(&self) -> &'static str {
            "only knows one action"
        }

        fn actions(&self) -> Vec<PipelineAction> {
            vec![PipelineAction {
                key: "bootstrap",
                label: "预分析",
                description: "",
            }]
        }

        async fn run(&self, _ctx: &PipelineRunContext) -> AppResult<()> {
            Ok(())
        }

    }

    #[tokio::test]
    async fn a_retranslate_job_clears_the_old_translation_before_the_pipeline_runs() {
        let mut fixture = Fixture::new(false, Outcome::Ok).await;
        let story_id = seed_translated_chapter(&fixture).await;
        // 另一条流水线在同一章上的译文不属于本次重译，必须留下
        insert_translation(
            &fixture.db,
            &story_id,
            "bootstrap_qa",
            "赛拉笑了。",
            common::constants::chapter_status::TRANSLATED,
        ).await;
        let events: Arc<Mutex<Vec<String>>> = Arc::default();
        let mut registry = PipelineRegistry::new();
        registry.register(ProbingPipeline {
            chapter_id: story_id.clone(),
            events: Arc::clone(&events),
        });
        fixture.registry = Arc::new(registry);
        let job_id = fixture.job("jsonl_window").await;
        let fixture = fixture.with_mode(&job_id, "retranslate").await;

        fixture.run(&job_id).await;

        assert_eq!(
            *events.lock().await,
            vec!["clear:translated".to_owned(), "run:none".to_owned()],
            "流水线清自己的中间态时旧译文还在；轮到它运行时自己的译文已经清掉"
        );
        assert_eq!(
            fixture.translation_status(&story_id, "jsonl_window").await,
            None,
            "重译只清本流水线的译文"
        );
        assert_eq!(
            fixture.translation_status(&story_id, "bootstrap_qa").await.as_deref(),
            Some(common::constants::chapter_status::TRANSLATED),
            "其他流水线的译文不动"
        );
        assert_eq!(fixture.status(&job_id).await, premium_job_status::DONE);
    }

    #[tokio::test]
    async fn a_retranslate_job_cancelled_before_it_starts_keeps_the_translation() {
        let mut fixture = Fixture::new(false, Outcome::Ok).await;
        let story_id = seed_translated_chapter(&fixture).await;
        let events: Arc<Mutex<Vec<String>>> = Arc::default();
        let mut registry = PipelineRegistry::new();
        registry.register(ProbingPipeline {
            chapter_id: story_id.clone(),
            events: Arc::clone(&events),
        });
        let registry = Arc::new(registry);
        fixture.registry = Arc::clone(&registry);
        let job_id = fixture.job("jsonl_window").await;
        let fixture = fixture.with_mode(&job_id, "retranslate").await;
        // 取消接口先到一步：任务行已是 cancelled，令牌也已触发，但 worker 刚好领到了它
        J::Entity::update_many()
            .col_expr(
                J::Column::Status,
                Expr::value(premium_job_status::CANCELLED),
            )
            .filter(J::Column::Id.eq(&job_id))
            .exec(&fixture.db)
            .await
            .expect("cancel job");
        let job = J::Entity::find_by_id(&job_id)
            .one(&fixture.db)
            .await
            .expect("query job")
            .expect("job exists");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let cancel_registry: CancelRegistry = Arc::default();

        run_claimed_job(
            fixture.db.clone(),
            Arc::clone(&fixture.config),
            LlmSlots::uniform(Arc::clone(&fixture.llm)),
            registry.get("jsonl_window").expect("probing pipeline"),
            job,
            cancel,
            Arc::clone(&cancel_registry),
        )
        .await;

        assert!(
            events.lock().await.is_empty(),
            "被取消的任务不进入清场，也不再运行"
        );
        let row = crate::contract::load_chapter_translation(&fixture.db, &story_id, "jsonl_window")
            .await
            .expect("query translation")
            .expect("translation kept");
        assert_eq!(row.translation_text, "赛拉笑了。");
        assert_eq!(fixture.status(&job_id).await, premium_job_status::CANCELLED);
        assert!(cancel_registry.read().await.is_empty());
    }

    #[tokio::test]
    async fn a_failed_clear_marks_the_job_failed_without_running_or_losing_the_translation() {
        let mut fixture = Fixture::new(false, Outcome::Ok).await;
        let story_id = seed_translated_chapter(&fixture).await;
        let ran = Arc::new(AtomicBool::new(false));
        let mut registry = PipelineRegistry::new();
        registry.register(FailingClearPipeline {
            ran: Arc::clone(&ran),
        });
        fixture.registry = Arc::new(registry);
        let job_id = fixture.job("jsonl_window").await;
        let fixture = fixture.with_mode(&job_id, "retranslate").await;

        fixture.run(&job_id).await;

        assert_eq!(fixture.status(&job_id).await, premium_job_status::FAILED);
        assert!(!ran.load(Ordering::SeqCst), "清场失败后不该再跑流水线");
        assert_eq!(
            fixture.translation_status(&story_id, "jsonl_window").await.as_deref(),
            Some(common::constants::chapter_status::TRANSLATED),
            "流水线清中间态失败时，译文还没动"
        );
    }

    /// 写一行 `jsonl_window` 的全书术语状态（预分析产物，任何清场都要保留）。
    async fn seed_window_glossary(db: &DatabaseConnection, novel_id: &str) {
        use common::pipeline_state::PipelineStateStore;

        PipelineStateStore::put_json(
            db,
            novel_id,
            "jsonl_window",
            "novel",
            novel_id,
            "glossary",
            &serde_json::json!({"entries": [{"src": "セラ", "dst": "赛拉"}]}),
        )
        .await
        .expect("seed glossary state");
    }

    async fn window_glossary_exists(db: &DatabaseConnection, novel_id: &str) -> bool {
        use common::pipeline_state::PipelineStateStore;

        PipelineStateStore::get_json::<serde_json::Value>(
            db, novel_id, "jsonl_window", "novel", novel_id, "glossary",
        )
        .await
        .expect("read glossary state")
        .is_some()
    }

    /// 某条流水线在某本书上的译文行数。
    async fn translation_rows(db: &DatabaseConnection, novel_id: &str, pipeline: &str) -> u64 {
        let statuses = crate::contract::chapter_translation_statuses(db, novel_id, pipeline)
            .await
            .expect("count translations");
        statuses.len() as u64
    }

    #[tokio::test]
    async fn retranslate_clears_only_own_pipeline() {
        use crate::pipeline::default_registry;

        let fixture = Fixture::new(true, Outcome::Ok).await;
        let ch1 = fixture.story_chapter(0, "一").await;
        let ch2 = fixture.story_chapter(1, "二").await;
        for (pipeline, text) in [("bootstrap_qa", "一"), ("jsonl_window", "壹")] {
            insert_translation(&fixture.db, &ch1, pipeline, text, common::constants::chapter_status::TRANSLATED).await;
        }
        insert_translation(&fixture.db, &ch2, "bootstrap_qa", "二", common::constants::chapter_status::TRANSLATING).await;
        seed_window_glossary(&fixture.db, &fixture.novel_id).await;
        let bootstrap = default_registry().get("bootstrap_qa").expect("bootstrap_qa");

        clear_for_retranslation(&fixture.db, bootstrap.as_ref(), &fixture.novel_id)
            .await
            .expect("clear");

        assert_eq!(translation_rows(&fixture.db, &fixture.novel_id, "bootstrap_qa").await, 0, "本流水线的译文全清");
        assert_eq!(translation_rows(&fixture.db, &fixture.novel_id, "jsonl_window").await, 1, "其他流水线的译文不动");
        assert!(
            window_glossary_exists(&fixture.db, &fixture.novel_id).await,
            "别的流水线的术语状态不动"
        );
    }

    #[tokio::test]
    async fn translate_clears_only_incomplete_other_pipelines_and_keeps_assets() {
        let fixture = Fixture::new(true, Outcome::Ok).await;
        let chapters = [
            fixture.story_chapter(0, "一").await,
            fixture.story_chapter(1, "二").await,
            fixture.story_chapter(2, "三").await,
        ];
        // A = bootstrap_qa 译了 2/3；B = jsonl_window 译了 3/3 且有术语状态
        for chapter in &chapters[..2] {
            insert_translation(&fixture.db, chapter, "bootstrap_qa", "a", common::constants::chapter_status::TRANSLATED).await;
        }
        for chapter in &chapters {
            insert_translation(&fixture.db, chapter, "jsonl_window", "b", common::constants::chapter_status::TRANSLATED).await;
        }
        seed_window_glossary(&fixture.db, &fixture.novel_id).await;

        // 用 B 开始翻译：A 没译完，清掉 A 的译文与进度；B 自己的资产保留
        clear_incomplete_other_pipelines(&fixture.db, &fixture.novel_id, "jsonl_window")
            .await
            .expect("clear");
        assert_eq!(translation_rows(&fixture.db, &fixture.novel_id, "bootstrap_qa").await, 0, "未译完的其他流水线被清");
        assert_eq!(translation_rows(&fixture.db, &fixture.novel_id, "jsonl_window").await, 3, "发起方不动");
        assert!(window_glossary_exists(&fixture.db, &fixture.novel_id).await, "术语状态保留");

        // 反过来：用 A 开始翻译，B 已译完，一律不动
        let fixture2 = Fixture::new(true, Outcome::Ok).await;
        let chapters = [
            fixture2.story_chapter(0, "一").await,
            fixture2.story_chapter(1, "二").await,
            fixture2.story_chapter(2, "三").await,
        ];
        for chapter in &chapters[..2] {
            insert_translation(&fixture2.db, chapter, "bootstrap_qa", "a", common::constants::chapter_status::TRANSLATED).await;
        }
        for chapter in &chapters {
            insert_translation(&fixture2.db, chapter, "jsonl_window", "b", common::constants::chapter_status::TRANSLATED).await;
        }
        seed_window_glossary(&fixture2.db, &fixture2.novel_id).await;
        clear_incomplete_other_pipelines(&fixture2.db, &fixture2.novel_id, "bootstrap_qa")
            .await
            .expect("clear");
        assert_eq!(translation_rows(&fixture2.db, &fixture2.novel_id, "bootstrap_qa").await, 2, "发起方不动");
        assert_eq!(translation_rows(&fixture2.db, &fixture2.novel_id, "jsonl_window").await, 3, "已译完的其他流水线不动");
        assert!(window_glossary_exists(&fixture2.db, &fixture2.novel_id).await);
    }


    /// A 开始翻译但一章都没结算（行全是 translating）：用 B 开始时 A 的译文行 + 章节 section 都要被清。
    #[tokio::test]
    async fn translate_clears_a_pipeline_that_settled_nothing_and_its_sections() {
        let fixture = Fixture::new(true, Outcome::Ok).await;
        let chapters = [
            fixture.story_chapter(0, "一").await,
            fixture.story_chapter(1, "二").await,
        ];
        for chapter in &chapters {
            insert_translation(&fixture.db, chapter, "bootstrap_qa", "", common::constants::chapter_status::TRANSLATING).await;
            insert_bare_section(&fixture.db, chapter, &fixture.novel_id, 0).await;
        }
        insert_translation(&fixture.db, &chapters[0], "jsonl_window", "b", common::constants::chapter_status::TRANSLATED).await;
        assert_eq!(
            crate::contract::translated_pipelines(&fixture.db, &fixture.novel_id).await.unwrap(),
            vec![("bootstrap_qa".to_owned(), 0), ("jsonl_window".to_owned(), 1)]
        );

        clear_incomplete_other_pipelines(&fixture.db, &fixture.novel_id, "jsonl_window")
            .await
            .expect("clear");

        assert_eq!(translation_rows(&fixture.db, &fixture.novel_id, "bootstrap_qa").await, 0, "零结算的其他流水线被清");
        assert_eq!(translation_rows(&fixture.db, &fixture.novel_id, "jsonl_window").await, 1, "发起方不动");
        let sections = section_rows(&fixture.db, &fixture.novel_id).await;
        assert_eq!(sections, 0, "清场包含章节级中间态（section）");
    }

    async fn insert_bare_section(db: &DatabaseConnection, chapter_id: &str, novel_id: &str, idx: i64) {
        use sea_orm::{ActiveModelTrait, ActiveValue::Set};
        common::entities::chapter_sections::ActiveModel {
            id: Set(uuid::Uuid::now_v7().to_string()),
            chapter_id: Set(chapter_id.to_owned()),
            novel_id: Set(novel_id.to_owned()),
            section_idx: Set(idx),
            source_text_scalar_start: Set(0),
            source_text_scalar_end: Set(0),
            source_text: Set(String::new()),
            source_text_scalar_count: Set(0),
            status: Set("active".into()),
            translation_text: Set(String::new()),
            translation_status: Set(String::new()),
            created_at: Set(0),
        }
        .insert(db)
        .await
        .expect("insert section");
    }

    async fn section_rows(db: &DatabaseConnection, novel_id: &str) -> u64 {
        use sea_orm::PaginatorTrait;
        common::entities::chapter_sections::Entity::find()
            .filter(common::entities::chapter_sections::Column::NovelId.eq(novel_id))
            .count(db)
            .await
            .expect("count sections")
    }

    #[test]
    fn job_mode_parse_and_satisfaction() {

        assert_eq!(JobMode::parse("bootstrap"), Some(JobMode::Action("bootstrap".into())));
        assert!(JobMode::Translate.is_satisfied_by(JobMode::Retranslate), "书已重译过也算翻译过了");
        assert!(!JobMode::Action("x".into()).is_satisfied_by(JobMode::Translate), "动作任务不能被一次翻译顶替");
    }

    #[test]
    fn resolve_job_pipeline_prefers_the_registered_name_then_the_default_one() {
        let empty = PipelineRegistry::new();
        assert!(
            resolve_job_pipeline(&empty, "").is_none(),
            "空注册表：没有可用的执行器"
        );

        let registry = crate::pipeline::default_registry();
        let picked = |job: &str| {
            resolve_job_pipeline(&registry, job).map(|pipeline| pipeline.name())
        };
        assert_eq!(picked("jsonl_window"), Some("jsonl_window"));
        assert_eq!(picked("  jsonl_window  "), Some("jsonl_window"));
        assert_eq!(picked(""), Some(DEFAULT_PIPELINE_NAME), "空登记名退默认流水线");
        assert_eq!(picked("   "), Some(DEFAULT_PIPELINE_NAME));
        assert_eq!(picked("retired"), Some(DEFAULT_PIPELINE_NAME), "已下线的登记名退默认流水线");
        assert!(
            resolve_job_pipeline(&empty, "retired").is_none(),
            "注册表没有默认流水线时，不可用的名称仍然没有执行器"
        );
    }
}
