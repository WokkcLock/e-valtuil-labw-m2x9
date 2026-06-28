# Premium 精翻 Pipeline 服务化 — 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
>
> **提交策略**：遵循用户约定——**不自动 git commit**。每个 Task 末尾「Checkpoint」是建议提交点，由用户显式决定。

**Goal:** 将 premium pipeline 从 example 原型服务化为 HTTP API（worker 池执行 + 进度轮询 + 取消/删除 + catch_unwind 容错 + trace_id/task_id 日志）。

**Architecture:** tokio::mpsc 多消费者 worker 池（`Arc<Mutex<Receiver>>` 封装）消费 job 队列；DB（translation_jobs）持久化 + 重启恢复兜底；resume 加 cancel 检查点 + task_id span；catch_unwind 兜 panic；axum trace_id middleware + file JSON 日志。

**Tech Stack:** Rust + Axum + Sea-ORM + SQLite + tokio（mpsc + Mutex + catch_unwind）+ tracing + tracing_appender。

**Spec:** `docs/superpowers/specs/2026-06-27-premium-service-design.md`

---

## File Structure

| 文件 | 职责 |
|------|------|
| `src/contants/mod.rs` | `premium_job_status` 补 `QUEUED/RUNNING/CANCELLED/FAILED` |
| `src/config.rs` | 加 `premium_worker_count` + `log_file` |
| `src/modules/translation/worker.rs`（新）| `JobQueue`（mpsc 多消费者封装）+ worker handler + catch_unwind + 重启恢复 |
| `src/modules/translation/service.rs`（新）| HTTP handlers：start/detail/list/cancel/delete |
| `src/modules/translation/routes.rs`（新）| translation_routes() |
| `src/modules/translation/mod.rs` | 声明新模块 |
| `src/middleware/trace.rs`（新）| trace_id middleware（uuid + info_span + X-Request-Id）|
| `src/modules/translation/premium/mod.rs` | resume 加 `cancel_token` 参数 + `task_id` span |
| `src/modules/translation/premium/orchestrator.rs` | resume_chapter_loop / translate_chapter 加 cancel 检查点 |
| `src/modules/translation/premium/bootstrap/mod.rs` | do_bootstrap 加 cancel 检查点 |
| `src/state.rs` | 加 `job_queue: Arc<JobQueue>` |
| `src/main.rs` | tracing file layer + 启动恢复 + spawn worker |
| `src/app.rs` | merge translation_routes + trace middleware |

---

## Task 1: 常量与配置

**Files:**
- Modify: `src/contants/mod.rs`
- Modify: `src/config.rs`

- [ ] **Step 1: 补 premium_job_status 常量**

`src/contants/mod.rs` 的 `premium_job_status` 模块补：
```rust
pub mod premium_job_status {
    pub const BOOTSRAP: &str = "bootstrap";
    pub const RUNNING: &str = "running";       // 保留（worker 持有态总称）
    pub const DONE: &str = "done";
    pub const TRANSLATING: &str = "translating";
    // —— 服务化新增 ——
    pub const QUEUED: &str = "queued";
    pub const CANCELLED: &str = "cancelled";
    pub const FAILED: &str = "failed";
}
```

- [ ] **Step 2: config 加字段**

`src/config.rs`：`Config` struct + `RawConfig` + 默认值 + 赋值处加：
```rust
// Config / RawConfig 字段
pub premium_worker_count: usize,
pub log_file: String,

// 默认值函数
fn default_premium_worker_count() -> usize { 2 }
fn default_log_file() -> String { "./logs/app.log".into() }

// RawConfig 字段（serde）
#[serde(default = "default_premium_worker_count")]
premium_worker_count: usize,
#[serde(default = "default_log_file")]
log_file: String,

// from_raw 赋值
premium_worker_count: raw.premium_worker_count,
log_file: raw.log_file,
```

- [ ] **Step 3: 验证编译**

Run: `cargo build`
Expected: 通过。

- [ ] **Step 4: Checkpoint**

---

## Task 2: JobQueue 封装（mpsc 多消费者）

**Files:**
- Create: `src/modules/translation/worker.rs`
- Modify: `src/modules/translation/mod.rs`（加 `pub mod worker;`）

- [ ] **Step 1: 写失败测试（多 worker 消费无重复）**

`src/modules/translation/worker.rs` 末尾 `#[cfg(test)]`：
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

    #[tokio::test]
    async fn jobqueue_multi_worker_no_duplicate() {
        let processed = Arc::new(AtomicUsize::new(0));
        let p2 = Arc::clone(&processed);
        let queue = JobQueue::spawn(3, move |_job_id: String| {
            let p = Arc::clone(&p2);
            async move { p.fetch_add(1, Ordering::SeqCst); }
        });
        for i in 0..10 {
            queue.enqueue(format!("job_{i}")).await;
        }
        // 等所有 job 处理完（channel 满了会背压，给足时间）
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(processed.load(Ordering::SeqCst), 10, "10 个 job 应各被处理一次");
    }

    #[tokio::test]
    async fn jobqueue_enqueue_after_handle() {
        // enqueue 不 panic、能 send
        let queue = JobQueue::spawn(1, |_| async {});
        queue.enqueue("x".into()).await;
    }
}
```

- [ ] **Step 2: 跑测试验证失败**

Run: `cargo test --lib jobqueue`
Expected: FAIL（JobQueue 未定义）。

- [ ] **Step 3: 实现 JobQueue**

`src/modules/translation/worker.rs`：
```rust
use std::sync::Arc;
use std::future::Future;
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;

/// 任务队列：封装 mpsc 为多消费者语义（N worker 共享 receiver）。
pub struct JobQueue {
    tx: mpsc::Sender<String>,
    _workers: Vec<JoinHandle<()>>,
}

impl JobQueue {
    /// 启动 N 个 worker，每个 worker 从共享 receiver 拉 job_id 调 handler。
    /// handler 必须在锁外执行（长程 resume 不阻塞其他 worker）。
    pub fn spawn<F, Fut>(worker_count: usize, handler: F) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send,
    {
        let (tx, rx) = mpsc::channel::<String>(64);
        let rx = Arc::new(Mutex::new(rx));
        let handler = Arc::new(handler);
        let mut workers = Vec::new();
        for _ in 0..worker_count {
            let rx = Arc::clone(&rx);
            let handler = Arc::clone(&handler);
            workers.push(tokio::spawn(async move {
                loop {
                    // 锁只盖 recv，拿到 job 立即释放，handler 在锁外
                    let job_id = {
                        let mut g = rx.lock().await;
                        g.recv().await
                    };
                    match job_id {
                        Some(id) => handler(id).await,
                        None => return, // channel 关闭 → worker 退出
                    }
                }
            }));
        }
        Self { tx, _workers: workers }
    }

    pub async fn enqueue(&self, job_id: String) {
        let _ = self.tx.send(job_id).await;
    }
}
```

`src/modules/translation/mod.rs` 加 `pub mod worker;`。

- [ ] **Step 4: 跑测试验证通过**

Run: `cargo test --lib jobqueue`
Expected: PASS。

- [ ] **Step 5: Checkpoint**

---

## Task 3: trace_id middleware

**Files:**
- Create: `src/middleware/trace.rs`
- Modify: `src/middleware/mod.rs`（加 `pub mod trace;`，如无 mod.rs 则在 lib.rs / main.rs 声明）

- [ ] **Step 1: 实现 trace_id middleware**

`src/middleware/trace.rs`：
```rust
use axum::http::{Request, header::HeaderName};
use axum::middleware::Next;
use axum::response::Response;
use uuid::Uuid;

/// 每请求生成 trace_id（或读 X-Request-Id），建 tracing span，响应回 X-Request-Id。
pub async fn trace_id_middleware(mut req: Request<axum::body::Body>, next: Next) -> Response {
    let trace_id = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| Uuid::now_v7().to_string());
    req.extensions_mut().insert(trace_id.clone());
    let span = tracing::info_span!("http_request", trace_id = %trace_id);
    let mut resp = span.in_scope(|| async move { next.run(req).await }).await;
    resp.headers_mut().insert(
        HeaderName::from_static("x-request-id"),
        trace_id.parse().unwrap(),
    );
    resp
}
```

> 注：`span.in_scope(|| async)` 在 axum + tracing 下推荐用 `tracing::Instrument`，但 middleware 内手动 span 也行。若编译有 lifetime 问题，改用 `tracing::instrument` skip 或 `info_span!` + `enter`。先按上写，编译不过再调。

- [ ] **Step 2: 验证编译**

Run: `cargo build`
Expected: 通过（middleware 还没挂载，只编译）。

- [ ] **Step 3: Checkpoint**

> middleware 的端到端测试（响应头含 X-Request-Id）放在 Task 7（app 挂载后）集成验证。

---

## Task 4: resume 加 cancel_token + task_id span

**Files:**
- Modify: `src/modules/translation/premium/mod.rs`
- Modify: `src/modules/translation/premium/orchestrator.rs`
- Modify: `src/modules/translation/premium/bootstrap/mod.rs`

- [ ] **Step 1: resume 签名加 cancel_token + task_id span**

`src/modules/translation/premium/mod.rs` 的 `resume`：
```rust
use tokio_util::sync::CancellationToken;

pub async fn resume(
    &self,
    novel_id: &str,
    options: &ResumeOptions,
    cancel: CancellationToken,           // ← 新增
) -> AppResult<()> {
    let task_id = /* job_id，由调用方传入或此处查 job */;  // 见 Task 5 worker 传 job_id
    let span = tracing::info_span!("task", task_id = %task_id);
    let _enter = span.enter();

    // 1. failed 策略
    if options.retry_failed { self.reset_failed_sections(novel_id).await?; }
    // 2. bootstrap
    let job_status = self.find_premium_job_status(novel_id).await?;
    if matches!(job_status.as_deref(), None | Some(premium_job_status::BOOTSRAP)) {
        let node = BootStrapNode::new(/* ... */);
        let job = node.get_or_create_job(novel_id).await?;
        node.do_bootstrap(&job, novel_id, cancel.clone()).await?;   // ← 传 cancel
    }
    // 3. 翻译续跑
    if cancel.is_cancelled() { return Ok(()); }    // ← cancel 检查点
    let orch = Orchestrator::new(/* ... */);
    orch.resume_chapter_loop(novel_id, cancel.clone()).await?;     // ← 传 cancel
    // 4. mark done
    if self.all_chapters_settled(novel_id).await? {
        self.mark_job_done(novel_id).await?;
    }
    Ok(())
}
```

> 若 `task_id` 不便从 resume 内拿（resume 只收 novel_id），改为 `resume` 接收 `job_id` 参数，worker 传入。调整签名：`resume(novel_id, options, cancel, job_id)`，span 用 job_id。

- [ ] **Step 2: orchestrator 的循环加 cancel 检查点**

`src/modules/translation/premium/orchestrator.rs`：
```rust
pub async fn resume_chapter_loop(&self, novel_id: &str, cancel: CancellationToken) -> AppResult<()> {
    let chapters = self.load_chapters_in_order(novel_id).await?;
    for chapter in chapters {
        if cancel.is_cancelled() { return Ok(()); }       // ← 章间检查点
        if chapter.translation_status == chapter_status::TRANSLATED { continue; }
        if let Err(e) = self.translate_chapter(&chapter.id, cancel.clone()).await {
            tracing::warn!(chapter_id = %chapter.id, error = %e, "translate_chapter failed, skipping");
        }
    }
    Ok(())
}

async fn translate_chapter(&self, chapter_id: &str, cancel: CancellationToken) -> AppResult<()> {
    // ... 现有逻辑 ...
    for segment in &segments {
        if cancel.is_cancelled() { return Ok(()); }       // ← 段间检查点
        // ... 翻译 ...
    }
    // ...
}
```

- [ ] **Step 3: bootstrap do_bootstrap 加 cancel 参数 + 检查点**

`src/modules/translation/premium/bootstrap/mod.rs`：
```rust
pub async fn do_bootstrap(&self, job: &OrmTranslationJob::Model, novel_id: &str, cancel: CancellationToken) -> Result<()> {
    // ... 现有逻辑 ...
    for (chapter_idx, chapter_id) in chapter_ids.into_iter().enumerate() {
        if cancel.is_cancelled() { return Ok(()); }       // ← 章间检查点
        // ... 现有 chapter 循环 ...
        for (sec_idx, seg) in segments[start_idx..].iter().enumerate() {
            if cancel.is_cancelled() { return Ok(()); }   // ← section 间检查点
            // ... run_segment ...
        }
    }
    // ...
}
```

- [ ] **Step 4: 更新 examples/premium.rs 调用方（让它编译）**

`examples/premium.rs` 的 `int_run` / `clear_run` 调 `resume` 处加 `CancellationToken`：
```rust
use tokio_util::sync::CancellationToken;
// ...
pipeline.resume(novel_id, &opts, CancellationToken::new()).await?;
```

- [ ] **Step 5: 验证编译 + 现有测试**

Run: `cargo build && cargo test --lib`
Expected: 编译通过，现有 54 测试不破（测试里调 resume 的地方同步加 `CancellationToken::new()`）。

- [ ] **Step 6: Checkpoint**

---

## Task 5: worker handler + catch_unwind + 重启恢复

**Files:**
- Modify: `src/modules/translation/worker.rs`

- [ ] **Step 1: 写 worker handler + catch_unwind**

`src/modules/translation/worker.rs` 加（JobQueue 之外）：
```rust
use crate::entities::translation_jobs as J;
use crate::contants::premium_job_status;
use crate::error::AppResult;
use crate::modules::translation::premium::{PremiumPipeline, ResumeOptions};
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, sea_query::Expr};
use std::panic::AssertUnwindSafe;
use futures::FutureExt;
use tokio_util::sync::CancellationToken;
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;

/// per-job cancel_token 注册表（cancel 接口用 job_id 触发）
pub type CancelRegistry = Arc<RwLock<std::collections::HashMap<String, CancellationToken>>>;

/// worker 处理一个 job：claim → resume → 更新 status；catch_unwind 兜 panic。
pub async fn run_job(
    db: DatabaseConnection,
    pipeline: Arc<PremiumPipeline>,
    job_id: String,
    cancel_registry: CancelRegistry,
) {
    let _span = tracing::info_span!("task", task_id = %job_id).entered();

    // 注册 cancel_token
    let cancel = CancellationToken::new();
    cancel_registry.write().await.insert(job_id.clone(), cancel.clone());

    // claim: queued → running
    let now = chrono::Utc::now().timestamp();
    let claimed = J::Entity::update_many()
        .col_expr(J::Column::Status, Expr::value(premium_job_status::RUNNING))
        .col_expr(J::Column::UpdatedAt, Expr::value(now))
        .filter(J::Column::Id.eq(&job_id))
        .filter(J::Column::Status.eq(premium_job_status::QUEUED))
        .exec(&db).await.map(|r| r.rows_affected()).unwrap_or(0);
    if claimed == 0 {
        // 已被其他 worker claim 或状态变了，跳过
        cancel_registry.write().await.remove(&job_id);
        return;
    }

    // 查 novel_id
    let novel_id = match J::Entity::find_by_id(&job_id).one(&db).await {
        Ok(Some(j)) => j.novel_id,
        _ => { cancel_registry.write().await.remove(&job_id); return; }
    };

    // 跑 resume，catch_unwind 兜 panic
    let result = AssertUnwindSafe(pipeline.resume(&novel_id, &ResumeOptions::default(), cancel.clone(), &job_id))
        .catch_unwind().await;

    let final_status = match result {
        Ok(Ok(())) => premium_job_status::DONE,        // 注：resume 内部可能因 settled 判 done，这里再确认
        Ok(Err(e)) => { tracing::error!(error = %e, "job failed"); premium_job_status::FAILED }
        Err(panic) => { tracing::error!(?panic, "job panic, caught"); premium_job_status::FAILED }
    };

    // 注意：cancelled 状态由 cancel 接口直接写 DB；这里只在未 cancelled 时覆盖
    let cur = J::Entity::find_by_id(&job_id).one(&db).await.ok().flatten();
    if matches!(cur.map(|j| j.status).as_deref(), Some(s) if s == premium_job_status::CANCELLED) {
        // 已被取消，不覆盖
    } else {
        let _ = J::Entity::update_many()
            .col_expr(J::Column::Status, Expr::value(final_status))
            .col_expr(J::Column::UpdatedAt, Expr::value(chrono::Utc::now().timestamp()))
            .filter(J::Column::Id.eq(&job_id))
            .exec(&db).await;
    }
    cancel_registry.write().await.remove(&job_id);
}

/// 启动恢复：扫 running/bootstrap/translating → reset queued → 返回需重入队的 job_id。
pub async fn recover_incomplete_jobs(db: &DatabaseConnection) -> AppResult<Vec<String>> {
    let stuck = J::Entity::find()
        .filter(J::Column::JobKind.eq("premium"))
        .filter(J::Column::Status.is_in(vec![
            premium_job_status::RUNNING.into(),
            premium_job_status::BOOTSRAP.into(),
            premium_job_status::TRANSLATING.into(),
        ]))
        .all(db).await?;
    let mut ids = Vec::new();
    for j in &stuck {
        let _ = J::Entity::update_many()
            .col_expr(J::Column::Status, Expr::value(premium_job_status::QUEUED))
            .filter(J::Column::Id.eq(&j.id))
            .exec(db).await;
        ids.push(j.id.clone());
    }
    Ok(ids)
}
```

> `PremiumPipeline::resume` 需调整签名加 `job_id` 参数（Task 4 Step 1 已提，此处确认）。若 PremiumPipeline 字段私有不便在 worker.rs 构造，run_job 接收已构造的 pipeline Arc。

- [ ] **Step 2: 写测试（recover_incomplete_jobs）**

`worker.rs` 测试模块加：
```rust
#[tokio::test]
async fn recover_resets_running_to_queued() {
    let db = crate::modules::translation::premium::test_support::setup_test_db().await;
    use crate::entities::translation_jobs as J;
    use sea_orm::ActiveValue::Set;
    // 插一个 running 的 premium job（novel 先插，参考 import_epub）
    // ... 建 novel + job(status=running, kind=premium) ...
    let ids = super::recover_incomplete_jobs(&db).await.unwrap();
    assert_eq!(ids.len(), 1);
    let j = J::Entity::find_by_id(&ids[0]).one(&db).await.unwrap().unwrap();
    assert_eq!(j.status, "queued");
}
```

- [ ] **Step 3: 跑测试 + 编译**

Run: `cargo test --lib recover_resets_running && cargo build`
Expected: PASS + 编译通过。

- [ ] **Step 4: Checkpoint**

---

## Task 6: HTTP handlers（service.rs）

**Files:**
- Create: `src/modules/translation/service.rs`
- Modify: `src/modules/translation/mod.rs`（加 `pub mod service;`）

- [ ] **Step 1: 实现 handlers**

`src/modules/translation/service.rs`：
```rust
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder};
use serde::Deserialize;
use crate::entities::{novels, translation_jobs as J};
use crate::error::{ApiResponse, AppError, AppResult};
use crate::modules::auth::middleware::AuthUser;
use crate::modules::translation::worker::CancelRegistry;
use crate::state::AppState;
use crate::contants::premium_job_status;

#[derive(Deserialize)]
pub struct StartBody { pub novel_id: String }

#[derive(Deserialize)]
pub struct ListQuery { pub page: Option<i64>, pub per_page: Option<i64> }

/// POST /translation/start：建 job(queued) + enqueue + 去重
pub async fn start(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(body): axum::Json<StartBody>,
) -> AppResult<Response> {
    // 校验 novel 归属
    let novel = novels::Entity::find_by_id(&body.novel_id).one(&state.db).await
        .ok().flatten().ok_or_else(|| AppError::NotFound("novel".into()))?;
    if novel.user_id != auth_user.user.id { return Err(AppError::Forbidden); }

    // 去重：同 novel 已有 queued/running/bootstrap/translating 的 premium job
    let existing = J::Entity::find()
        .filter(J::Column::NovelId.eq(&body.novel_id))
        .filter(J::Column::JobKind.eq("premium"))
        .filter(J::Column::Status.is_in(vec![
            premium_job_status::QUEUED.into(), premium_job_status::RUNNING.into(),
            premium_job_status::BOOTSRAP.into(), premium_job_status::TRANSLATING.into(),
        ]))
        .order_by_desc(J::Column::CreatedAt).one(&state.db).await?;
    let job_id = if let Some(j) = existing {
        j.id
    } else {
        let id = crate::utils::uuid::new_translation_job_id();
        let now = chrono::Utc::now().timestamp();
        J::ActiveModel {
            id: sea_orm::ActiveValue::Set(id.clone()),
            user_id: sea_orm::ActiveValue::Set(auth_user.user.id.clone()),
            novel_id: sea_orm::ActiveValue::Set(body.novel_id.clone()),
            status: sea_orm::ActiveValue::Set(premium_job_status::QUEUED.into()),
            created_at: sea_orm::ActiveValue::Set(now),
            updated_at: sea_orm::ActiveValue::Set(now),
            job_kind: sea_orm::ActiveValue::Set("premium".into()),
            checkpoint_json: sea_orm::ActiveValue::Set(String::new()),
            ..Default::default()
        }.insert(&state.db).await?.id
    };
    state.job_queue.enqueue(job_id.clone()).await;
    Ok(ApiResponse::success_with(serde_json::json!({ "job_id": job_id, "status": "queued" })))
}

/// GET /translation/jobs/{id}：detail + 进度
pub async fn detail(State(state): State<AppState>, auth_user: AuthUser, Path(job_id): Path<String>) -> AppResult<Response> {
    let job = J::Entity::find_by_id(&job_id).one(&state.db).await
        .ok().flatten().ok_or_else(|| AppError::NotFound("job".into()))?;
    if job.user_id != auth_user.user.id { return Err(AppError::Forbidden); }
    // 进度统计：count chapter_sections
    use crate::entities::chapter_sections as S;
    let total: u64 = S::Entity::find().filter(S::Column::NovelId.eq(&job.novel_id)).count(&state.db).await.unwrap_or(0);
    let translated: u64 = S::Entity::find().filter(S::Column::NovelId.eq(&job.novel_id))
        .filter(S::Column::TranslationStatus.eq(crate::contants::chapter_section_status::TRANSLATED))
        .count(&state.db).await.unwrap_or(0);
    Ok(ApiResponse::success_with(serde_json::json!({
        "job_id": job.id, "status": job.status, "novel_id": job.novel_id,
        "progress": { "sections": { "total": total, "translated": translated } }
    })))
}

/// GET /translation/jobs：分页列表（仅当前用户）
pub async fn list(State(state): State<AppState>, auth_user: AuthUser, Query(q): Query<ListQuery>) -> AppResult<Response> {
    let page = q.page.unwrap_or(1).max(1);
    let per_page = q.per_page.unwrap_or(20).min(100);
    let pager = J::Entity::find()
        .filter(J::Column::UserId.eq(&auth_user.user.id))
        .filter(J::Column::JobKind.eq("premium"))
        .order_by_desc(J::Column::CreatedAt)
        .paginate(&state.db, per_page as u64);
    let total = pager.num_items().await.unwrap_or(0);
    let rows = pager.fetch_page((page - 1) as u64).await.unwrap_or_default();
    Ok(ApiResponse::success_with(serde_json::json!({
        "page": page, "per_page": per_page, "total": total,
        "items": rows.iter().map(|j| serde_json::json!({
            "job_id": j.id, "novel_id": j.novel_id, "status": j.status, "created_at": j.created_at
        })).collect::<Vec<_>>()
    })))
}

/// POST /translation/jobs/{id}/cancel
pub async fn cancel(State(state): State<AppState>, auth_user: AuthUser, Path(job_id): Path<String>) -> AppResult<Response> {
    let job = J::Entity::find_by_id(&job_id).one(&state.db).await.ok().flatten()
        .ok_or_else(|| AppError::NotFound("job".into()))?;
    if job.user_id != auth_user.user.id { return Err(AppError::Forbidden); }
    // 触发 cancel_token（如在注册表）
    if let Some(token) = state.cancel_registry.read().await.get(&job_id) {
        token.cancel();
    }
    let now = chrono::Utc::now().timestamp();
    let _ = J::Entity::update_many()
        .col_expr(J::Column::Status, sea_orm::sea_query::Expr::value(premium_job_status::CANCELLED))
        .col_expr(J::Column::UpdatedAt, sea_orm::sea_query::Expr::value(now))
        .filter(J::Column::Id.eq(&job_id))
        .exec(&state.db).await;
    Ok(ApiResponse::success())
}

/// DELETE /translation/jobs/{id}（语义 A：只删 job 记录）
pub async fn delete(State(state): State<AppState>, auth_user: AuthUser, Path(job_id): Path<String>) -> AppResult<Response> {
    let job = J::Entity::find_by_id(&job_id).one(&state.db).await.ok().flatten()
        .ok_or_else(|| AppError::NotFound("job".into()))?;
    if job.user_id != auth_user.user.id { return Err(AppError::Forbidden); }
    if !matches!(job.status.as_str(), "done" | "failed" | "cancelled") {
        return Err(AppError::BadRequest("job not finished".into()));
    }
    J::Entity::delete_by_id(job_id).exec(&state.db).await.ok();
    Ok(ApiResponse::success())
}
```

> `AppState` 需加 `job_queue` + `cancel_registry`（Task 7 state.rs）。`AppError::Forbidden` 若不存在用 `Forbidden`/对应变体。`..Default::default()` 对 J::ActiveModel 若不支持则逐字段填（参考 get_or_create_job）。

- [ ] **Step 2: 验证编译**

Run: `cargo build`
Expected: 编译通过（routes 还没挂载，handlers 只编译）。

- [ ] **Step 3: Checkpoint**

> handlers 的端到端测试（start 后能查到 job）放 Task 7 挂载后集成验证。

---

## Task 7: routes + state + app 挂载

**Files:**
- Create: `src/modules/translation/routes.rs`
- Modify: `src/modules/translation/mod.rs`（加 `pub mod routes;`）
- Modify: `src/state.rs`
- Modify: `src/app.rs`

- [ ] **Step 1: routes**

`src/modules/translation/routes.rs`：
```rust
use axum::routing::{get, post, delete};
use axum::Router;
use crate::state::AppState;
use super::service;

pub fn translation_routes() -> Router<AppState> {
    Router::new()
        .route("/translation/start", post(service::start))
        .route("/translation/jobs", get(service::list))
        .route("/translation/jobs/{id}", get(service::detail))
        .route("/translation/jobs/{id}/cancel", post(service::cancel))
        .route("/translation/jobs/{id}", delete(service::delete))
}
```

- [ ] **Step 2: state 加 job_queue + cancel_registry**

`src/state.rs`：
```rust
use crate::modules::translation::worker::{JobQueue, CancelRegistry};
// struct AppState 加：
pub job_queue: Arc<JobQueue>,
pub cancel_registry: CancelRegistry,
// new() 里初始化（worker 池在 main.rs spawn，state 先占位）—— 改为 new 接收 job_queue 参数
```

> 因为 `JobQueue::spawn` 要 handler（含 pipeline），而 pipeline 依赖 db/config，建议 `AppState::new` 在 main.rs 构造完后注入 job_queue。调整：`AppState::new(db, config, job_queue, cancel_registry)`，main.rs 先建 pipeline + spawn worker → 传入 AppState。

- [ ] **Step 3: app.rs 挂载 + trace middleware**

`src/app.rs`：
```rust
use crate::modules::translation::routes::translation_routes;
use crate::middleware::trace::trace_id_middleware;
// build_router 的 api_v1：
.merge(translation_routes())
// 顶层 layer（或 api_v1 layer）：
.layer(axum::middleware::from_fn(trace_id_middleware))
```

- [ ] **Step 4: 集成验证（编译 + 手动）**

Run: `cargo build`
Expected: 编译通过。
手动：`cargo run` → `curl -X POST .../translation/start -d '{"novel_id":"..."}'` → 返回 job_id + X-Request-Id 响应头。

- [ ] **Step 5: Checkpoint**

---

## Task 8: main.rs 启动（tracing file + 启动恢复 + spawn worker）

**Files:**
- Modify: `src/main.rs`

- [ ] **Step 1: tracing init 加 file layer**

`src/main.rs` tracing 初始化处（参考 examples/premium.rs 模式），加 file JSON layer + ChronoLocal timer：
```rust
let file_appender = tracing_appender::rolling::daily(".", &cfg.log_file);
let (file_writer, _log_guard) = tracing_appender::non_blocking(file_appender);
let timer = tracing_subscriber::fmt::time::ChronoLocal::new("%Y-%m-%d %H:%M:%S%.3f".into());
tracing_subscriber::registry()
    .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
    .with(tracing_subscriber::fmt::layer().json().with_timer(timer.clone()).with_writer(file_writer))
    .with(tracing_subscriber::fmt::layer().with_timer(timer).with_writer(std::io::stderr))
    .init();
```
> `_log_guard` 要保持存活到进程结束（不能 drop）。注意 tracing init 在单线程（参考 main.rs 现有约束）。

- [ ] **Step 2: 启动恢复 + spawn worker**

`src/main.rs` 的 block_on 内（db 建好之后，建 router 之前）：
```rust
// 1. 启动恢复
let recovered = crate::modules::translation::worker::recover_incomplete_jobs(&db).await.unwrap_or_default();
tracing::info!(recovered_count = recovered.len(), "recovered incomplete jobs");

// 2. 构造 pipeline + cancel_registry + spawn worker 池
let pipeline = Arc::new(crate::modules::translation::premium::PremiumPipeline::new(
    db.clone(), Arc::clone(&cfg), /* llm_client */
));
let cancel_registry: crate::modules::translation::worker::CancelRegistry =
    Arc::new(tokio::sync::RwLock::new(Default::default()));
let db2 = db.clone();
let cancel2 = Arc::clone(&cancel_registry);
let pipe2 = Arc::clone(&pipeline);
let job_queue = Arc::new(crate::modules::translation::worker::JobQueue::spawn(cfg.premium_worker_count, move |job_id: String| {
    let db = db2.clone();
    let pipe = Arc::clone(&pipe2);
    let cancel = Arc::clone(&cancel2);
    async move { crate::modules::translation::worker::run_job(db, pipe, job_id, cancel).await; }
}));

// 3. 重入恢复的 job
for id in recovered {
    job_queue.enqueue(id).await;
}

// 4. AppState 注入 job_queue + cancel_registry
let state = AppState::new(db, Arc::clone(&cfg), job_queue, cancel_registry);
```

> `PremiumPipeline::new` / `LlmClient` 构造参考现有 main.rs（state.llm）。worker handler 内 pipeline.resume 需 job_id 参数（Task 4 已统一签名）。

- [ ] **Step 3: 验证启动**

Run: `cargo build && cargo run`
Expected: 启动成功，日志同时输出 file（JSON，含 trace_id/task_id）+ console。无 job 时正常 serve。

- [ ] **Step 4: 集成测试（端到端）**

手动跑：
1. `curl -X POST /api/v1/translation/start -H 'cookie: ...' -d '{"novel_id":"n_xxx"}'` → 返回 job_id
2. `curl /api/v1/translation/jobs/{id}` → 看 status 流转（queued→running→bootstrap→translating→done）+ X-Request-Id 响应头
3. 翻译中 `curl -X POST /api/v1/translation/jobs/{id}/cancel` → status=cancelled，worker 在检查点停
4. `rg '"task_id":"tj_xxx"' logs/app.log` → 看到该任务全程日志
5. `cargo run`（重启）→ 自动恢复未完成 job

- [ ] **Step 5: Checkpoint**

---

## Self-Review 笔记

**Spec 覆盖**：
- worker 池（mpsc 封装）→ Task 2
- DB 兜底 + 重启恢复 → Task 5 recover + Task 8 启动恢复
- API（start/detail/list/cancel/delete）→ Task 6
- 鉴权 + 去重 → Task 6（AuthUser + 归属 + 去重查询）
- 取消（resume cancel 检查点）→ Task 4 + Task 5 cancel_registry + Task 6 cancel handler
- catch_unwind → Task 5 run_job
- 日志 file + trace_id + task_id → Task 3（trace middleware）+ Task 8（file layer）+ Task 4/5（task_id span）
- 配置 → Task 1

**已知简化 / 实现注意**：
- `PremiumPipeline::resume` 签名加 `job_id` 参数（Task 4 Step 1 提，Task 5 确认）
- `J::ActiveModel::..Default::default()` 若不支持，逐字段填（参考 get_or_create_job）
- `AppError::Forbidden` / `BadRequest` 变体名以 error.rs 实际为准
- trace middleware 的 `span.in_scope(|| async)` 若编译有 lifetime 问题，改 `tracing::Instrument` 或 `info_span!` + `enter`
- 测试主要覆盖 JobQueue（Task 2）+ recover（Task 5）+ 端到端（Task 8）；handler 单测需 axum test infra（MVP 用集成验证）

**未覆盖（明确排除，见 spec §9）**：SSE、失败详情入 DB、多实例、显式 retry。
