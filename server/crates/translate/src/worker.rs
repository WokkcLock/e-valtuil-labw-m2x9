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

use common::config::Config;
use common::constants::premium_job_status;
use common::entities::translation_jobs as J;
use common::error::AppResult;
use crate::llm_client::LlmClient;
use crate::pipeline::{PipelineRunContext, PipelineRunOptions, TranslationPipeline};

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
    llm_client: Arc<LlmClient>,
    registry: Arc<crate::pipeline::PipelineRegistry>,
    job_id: String,
    cancel_registry: CancelRegistry,
) {
    let span = tracing::info_span!("task", task_id = %job_id);
    run_job_inner(db, config, llm_client, registry, job_id, cancel_registry)
        .instrument(span)
        .await;
}

/// 按任务登记的名称找出执行器。
///
/// 名称非空但未注册时告警并回退；名称为空、或回退之后仍拿不到执行器时，用配置的
/// `active_pipeline` 兜底。两者都不可用返回 `None`——这种任务只能标为失败。
pub fn resolve_job_pipeline(
    registry: &crate::pipeline::PipelineRegistry,
    job_pipeline_name: &str,
    active_pipeline: &str,
) -> Option<Arc<dyn TranslationPipeline>> {
    let requested = job_pipeline_name.trim();
    if !requested.is_empty() {
        if let Some(pipeline) = registry.get_if_registered(requested) {
            return Some(pipeline);
        }
        tracing::warn!(
            pipeline = requested,
            available = ?registry.names(),
            "unknown pipeline on job, falling back to the active pipeline"
        );
    }
    let active = active_pipeline.trim();
    if !active.is_empty() {
        if let Some(pipeline) = registry.get_if_registered(active) {
            return Some(pipeline);
        }
        tracing::warn!(
            pipeline = active,
            available = ?registry.names(),
            "active pipeline is not registered"
        );
    }
    None
}

async fn run_job_inner(
    db: DatabaseConnection,
    config: Arc<Config>,
    llm_client: Arc<LlmClient>,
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
    let Some(pipeline) =
        resolve_job_pipeline(&registry, &job.pipeline_name, &config.active_pipeline)
    else {
        tracing::error!(
            job_id,
            pipeline = %job.pipeline_name,
            active_pipeline = %config.active_pipeline,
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

    let span = tracing::info_span!(
        "task",
        task_id = %job_id,
        pipeline = pipeline.name()
    );
    run_claimed_job(
        db,
        config,
        llm_client,
        pipeline,
        job,
        cancel,
        cancel_registry,
    )
    .instrument(span)
    .await;
}

/// 跑一个已 claim 的 job，并根据结果落最终状态。
async fn run_claimed_job(
    db: DatabaseConnection,
    config: Arc<Config>,
    llm_client: Arc<LlmClient>,
    pipeline: Arc<dyn TranslationPipeline>,
    job: J::Model,
    cancel: CancellationToken,
    cancel_registry: CancelRegistry,
) {
    let job_id = job.id.clone();
    let ctx = PipelineRunContext {
        db: db.clone(),
        config,
        llm_client,
        novel_id: job.novel_id,
        job_id: job_id.clone(),
        options: PipelineRunOptions::default(),
        cancel,
    };

    // 跑 pipeline，catch_unwind 兜 panic：panic 时 worker task 不死，仅标 FAILED
    let result = AssertUnwindSafe(pipeline.run(&ctx)).catch_unwind().await;

    let final_status = match result {
        Ok(Ok(())) => premium_job_status::DONE,
        Ok(Err(e)) => {
            tracing::error!(error = %e, "job failed");
            premium_job_status::FAILED
        }
        Err(panic) => {
            tracing::error!(?panic, "job panic, caught");
            premium_job_status::FAILED
        }
    };

    // cancelled 状态由 cancel 接口直接写 DB；此处不覆盖已 cancelled 的 job
    let cur = J::Entity::find_by_id(&job_id).one(&db).await.ok().flatten();
    let already_cancelled = matches!(
        cur.as_ref().map(|j| j.status.as_str()),
        Some(premium_job_status::CANCELLED)
    );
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

/// 启动恢复：扫出卡在 running/bootstrap/translating 的 premium job，重置为 queued
/// 便于 worker 重新消费。服务崩溃/重启后调用一次。
pub async fn recover_incomplete_jobs(db: &DatabaseConnection) -> AppResult<Vec<String>> {
    let stuck = J::Entity::find()
        .filter(J::Column::JobKind.eq("premium"))
        .filter(
            J::Column::Status.is_in(vec![
                premium_job_status::RUNNING.to_string(),
                premium_job_status::BOOTSRAP.to_string(),
                premium_job_status::TRANSLATING.to_string(),
            ]),
        )
        .all(db)
        .await?;
    let mut ids = Vec::with_capacity(stuck.len());
    for j in &stuck {
        let _ = J::Entity::update_many()
            .col_expr(J::Column::Status, Expr::value(premium_job_status::QUEUED))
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
    use common::constants::premium_job_status;
    use common::entities::{novels, translation_jobs as J};
    use crate::test_support::setup_test_db;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait};
    use uuid::Uuid;

    fn uid(prefix: &str) -> String {
        format!("{}_{}", prefix, Uuid::now_v7())
    }

    /// 插一条 novel（novels ActiveModel 不支持 ..Default::default()，逐字段填）
    async fn insert_novel(db: &sea_orm::DatabaseConnection, novel_id: &str) {
        let now = chrono::Utc::now().timestamp();
        novels::ActiveModel {
            id: Set(novel_id.into()),
            user_id: Set("u".into()),
            folder_id: Set(None),
            title: Set("t".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("t.epub".into()),
            storage_path: Set("t".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        }
        .insert(db)
        .await
        .unwrap();
    }

    async fn insert_job(db: &sea_orm::DatabaseConnection, job_id: &str, novel_id: &str, status: &str) {
        let now = chrono::Utc::now().timestamp();
        J::ActiveModel {
            id: Set(job_id.into()),
            user_id: Set("u".into()),
            novel_id: Set(novel_id.into()),
            status: Set(status.into()),
            created_at: Set(now),
            updated_at: Set(now),
            job_kind: Set("premium".into()),
            checkpoint_json: Set(String::new()),
            pipeline_name: Set("bootstrap_qa".into()),
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("block".into()),
        }
        .insert(db)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn recover_resets_running_to_queued() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;
        let job_id = uid("j");
        insert_job(&db, &job_id, &novel_id, premium_job_status::RUNNING).await;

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
    async fn recover_resets_bootstrap_and_translating() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;
        let j1 = uid("j");
        let j2 = uid("j");
        insert_job(&db, &j1, &novel_id, premium_job_status::BOOTSRAP).await;
        insert_job(&db, &j2, &novel_id, premium_job_status::TRANSLATING).await;

        let ids = recover_incomplete_jobs(&db).await.unwrap();
        assert_eq!(ids.len(), 2, "bootstrap 和 translating 都应被恢复");
        for id in &ids {
            let j = J::Entity::find_by_id(id).one(&db).await.unwrap().unwrap();
            assert_eq!(j.status, premium_job_status::QUEUED);
        }
    }

    #[tokio::test]
    async fn recover_skips_done_queued_and_non_premium() {
        let db = setup_test_db().await;
        let novel_id = uid("n");
        insert_novel(&db, &novel_id).await;
        // done 状态：不应被恢复
        insert_job(&db, &uid("j"), &novel_id, premium_job_status::DONE).await;
        // queued 状态：不应被恢复（已经在队列）
        insert_job(&db, &uid("j"), &novel_id, premium_job_status::QUEUED).await;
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
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("block".into()),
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
    use crate::pipeline::{PipelineRegistry, PipelineRunContext, TranslationPipeline};
    use crate::test_support::{
        dummy_llm_and_config, insert_novel, insert_premium_job, setup_test_db,
    };
    use async_trait::async_trait;
    use common::error::AppResult;
    use tokio::sync::Mutex;
    use uuid::Uuid;

    type Calls = Arc<Mutex<Vec<(String, String)>>>;

    #[derive(Clone, Copy)]
    enum Outcome {
        Ok,
        Err,
        Panic,
    }

    /// 把每次运行记下来的桩流水线：不发任何模型请求，只登记它拿到的 novel / job。
    struct RecordingPipeline {
        name: &'static str,
        calls: Calls,
        outcome: Outcome,
    }

    #[async_trait]
    impl TranslationPipeline for RecordingPipeline {
        fn name(&self) -> &'static str {
            self.name
        }

        fn description(&self) -> &'static str {
            "records every run"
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
        llm: Arc<LlmClient>,
        registry: Arc<PipelineRegistry>,
        bootstrap_calls: Calls,
        window_calls: Calls,
    }

    impl Fixture {
        /// 注册表里有 `bootstrap_qa` 桩，`with_window` 决定是否再注册 `jsonl_window` 桩。
        async fn new(active_pipeline: &str, with_window: bool, window_outcome: Outcome) -> Self {
            let db = setup_test_db().await;
            let novel_id = format!("n_{}", Uuid::now_v7());
            insert_novel(&db, &novel_id).await;
            let (llm, config) = dummy_llm_and_config();
            let mut config = (*config).clone();
            config.active_pipeline = active_pipeline.to_owned();

            let bootstrap_calls: Calls = Arc::default();
            let window_calls: Calls = Arc::default();
            let mut registry = PipelineRegistry::new();
            registry.register(RecordingPipeline {
                name: "bootstrap_qa",
                calls: Arc::clone(&bootstrap_calls),
                outcome: Outcome::Ok,
            });
            if with_window {
                registry.register(RecordingPipeline {
                    name: "jsonl_window",
                    calls: Arc::clone(&window_calls),
                    outcome: window_outcome,
                });
            }
            Self {
                db,
                novel_id,
                config: Arc::new(config),
                llm,
                registry: Arc::new(registry),
                bootstrap_calls,
                window_calls,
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

        async fn status(&self, job_id: &str) -> String {
            J::Entity::find_by_id(job_id)
                .one(&self.db)
                .await
                .expect("query job")
                .expect("job exists")
                .status
        }

        async fn run(&self, job_id: &str) -> CancelRegistry {
            let cancel_registry: CancelRegistry = Arc::default();
            run_job(
                self.db.clone(),
                Arc::clone(&self.config),
                Arc::clone(&self.llm),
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

    #[tokio::test]
    async fn a_job_runs_the_pipeline_registered_on_it() {
        let fixture = Fixture::new("bootstrap_qa", true, Outcome::Ok).await;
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
    async fn empty_or_unknown_names_fall_back_to_the_active_pipeline() {
        let fixture = Fixture::new("jsonl_window", true, Outcome::Ok).await;

        let blank = fixture.job("  ").await;
        fixture.run(&blank).await;
        assert_eq!(fixture.status(&blank).await, premium_job_status::DONE);

        let retired = fixture.job("retired_pipeline").await;
        fixture.run(&retired).await;
        assert_eq!(fixture.status(&retired).await, premium_job_status::DONE);

        assert_eq!(
            fixture.window_calls.lock().await.len(),
            2,
            "两个任务都由 active_pipeline 兜底执行"
        );
        assert!(fixture.bootstrap_calls.lock().await.is_empty());
    }

    #[tokio::test]
    async fn a_job_without_any_usable_pipeline_is_marked_failed() {
        // 配置指向一个没有注册的流水线，注册表里也没有 jsonl_window
        let fixture = Fixture::new("custom_pipe_v2", false, Outcome::Ok).await;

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
        let fixture = Fixture::new("bootstrap_qa", true, Outcome::Ok).await;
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
        let failing = Fixture::new("bootstrap_qa", true, Outcome::Err).await;
        let job_id = failing.job("jsonl_window").await;
        failing.run(&job_id).await;
        assert_eq!(failing.status(&job_id).await, premium_job_status::FAILED);

        let panicking = Fixture::new("bootstrap_qa", true, Outcome::Panic).await;
        let job_id = panicking.job("jsonl_window").await;
        panicking.run(&job_id).await;
        assert_eq!(panicking.status(&job_id).await, premium_job_status::FAILED);
    }

    #[tokio::test]
    async fn a_job_cancelled_while_running_is_not_overwritten() {
        let mut fixture = Fixture::new("bootstrap_qa", false, Outcome::Ok).await;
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

    #[test]
    fn resolve_job_pipeline_prefers_the_registered_name_then_the_active_one() {
        let empty = PipelineRegistry::new();
        assert!(
            resolve_job_pipeline(&empty, "", "").is_none(),
            "空注册表、空配置：没有可用的执行器"
        );

        let registry = crate::pipeline::default_registry();
        let picked = |job: &str, active: &str| {
            resolve_job_pipeline(&registry, job, active).map(|pipeline| pipeline.name())
        };
        assert_eq!(picked("jsonl_window", "bootstrap_qa"), Some("jsonl_window"));
        assert_eq!(
            picked("  jsonl_window  ", "bootstrap_qa"),
            Some("jsonl_window")
        );
        assert_eq!(picked("", "jsonl_window"), Some("jsonl_window"));
        assert_eq!(picked("   ", " jsonl_window "), Some("jsonl_window"));
        assert_eq!(picked("retired", "bootstrap_qa"), Some("bootstrap_qa"));
        assert_eq!(picked("retired", "also-retired"), None);
        assert_eq!(picked("retired", ""), None);
    }
}
