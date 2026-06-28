# Premium 精翻 Pipeline 服务化设计

> 日期：2026-06-27
> 分支：`feat/premium-only`
> 状态：设计中

## 1. 背景

Premium 精翻 pipeline（bootstrap + 翻译）目前以 `examples/premium.rs` 原型验证：手动调 `PremiumPipeline::resume(novel_id, opts)` 跑长程任务（一本书几小时），断点续跑已具备（DB 状态驱动 + segment 级落库）。需要将其服务化为前端可调用的 HTTP API。

## 2. 目标与非目标

### 目标
1. **HTTP 接口**：前端能触发翻译、查进度、取消、删任务。
2. **长程任务执行**：worker 池消费 job 队列，进程重启可恢复。
3. **复用现有能力**：`PremiumPipeline::resume`（幂等核心）、`translation_jobs` 表（持久化 + checkpoint）、`chapter_sections`（segment 级进度）、`llm_client`（限流复用）。

### 非目标（明确排除）
- **SSE 实时推送**：MVP 用轮询，SSE 接口后续加。
- **失败详情入 DB**：MVP 失败只标 `status=failed` + 日志，错误详情不入库（`last_error_*` 字段已删）。
- **多实例/独立扩容**：单进程 worker 池，不做分布式调度。
- **retry 接口**：MVP 不提供显式 retry（`resume` 本身幂等，删 job 后重新 start 即重跑）。

## 3. 总体架构

**worker 池 + 内存 channel 分发 + DB 兜底重启恢复**：

```
前端 POST /api/v1/translation/start {novel_id}
  → AuthUser + 校验 novel 归属
  → 去重：同 novel 已有 queued/running premium job → 返回已有 job_id
  → 建 job(status=queued, kind=premium, user_id, novel_id) 入 translation_jobs
  → channel.send(job_id)            ← 通知 worker
  → 返回 {job_id, status}

worker 池（main.rs spawn N 个，共享 state.llm）
  loop {
    job_id = channel.recv()                          ← 从 channel 拉
    atomic claim: UPDATE jobs SET status='running' WHERE id=? AND status='queued'
    PremiumPipeline::resume(novel_id, opts)          ← 行进中 resume 内部 save_checkpoint
    → done / failed / cancelled
  }

前端轮询 GET /api/v1/translation/jobs/{id}
  → status + 进度（chapters/sections 计数，DB 实时统计）
```

## 4. 详设

### 4.1 worker 调度（tokio::mpsc 多消费者封装）

不引入 `async-channel` 依赖，用 `tokio::mpsc` + `Arc<Mutex<Receiver>>` 封装多消费者语义：

```rust
pub struct JobQueue {
    tx: mpsc::Sender<String>,           // 传 job_id
    _workers: Vec<JoinHandle<()>>,
}

impl JobQueue {
    pub fn spawn<F, Fut>(worker_count: usize, handler: F) -> Self
    where F: Fn(String) -> Fut + Send + Sync + 'static, Fut: Future<Output = ()> + Send {
        let (tx, rx) = mpsc::channel::<String>(64);
        let rx = Arc::new(tokio::sync::Mutex::new(rx));
        let handler = Arc::new(handler);
        let mut workers = Vec::new();
        for _ in 0..worker_count {
            let rx = Arc::clone(&rx);
            let handler = Arc::clone(&handler);
            workers.push(tokio::spawn(async move {
                loop {
                    // 锁只盖 recv，拿到 job 立即释放，handler 在锁外（长程 resume 不阻塞其他 worker）
                    let job_id = {
                        let mut g = rx.lock().await;
                        g.recv().await
                    };
                    match job_id {
                        Some(id) => handler(id).await,
                        None => return,  // channel 关闭 → worker 退出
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

**关键点**：
- `tokio::sync::Mutex`（非 std，可跨 await）
- 锁粒度只盖 `recv`，handler 在锁外（worker 真并发跑 resume）
- `mpsc::Receiver` 不能 clone → 必须 `Arc<Mutex<Receiver>>` 让 N worker 共享
- channel 关闭（tx drop）→ `recv` 返回 `None` → worker 退出（天然优雅关闭）

### 4.2 状态机

```
queued（入队）→ running → done
                     → failed
                     → cancelled
```

- `queued`：POST start 创建，等 worker claim
- `running`：worker 持有，resume 内部把 status 推进到 `bootstrap` / `translating`（子阶段，前端可见）
- `done`：全部章节处理完（`all_chapters_settled`）
- `failed`：resume 整体 Err（如 bootstrap 彻底失败）
- `cancelled`：用户取消

### 4.3 重启恢复（DB 兜底）

main.rs 启动时：
```
1. 扫 translation_jobs WHERE status IN ('running','bootstrap','translating') AND job_kind='premium'
2. 逐个 reset 为 'queued'
3. channel.send(job_id) 重新入队
```
worker 起来后正常消费；resume 靠 `checkpoint_json` + `chapter_sections` 状态断点续跑（不重复已完成部分）。**同时兜住 worker panic 留下的脏 running 状态**（下次重启清掉）。

### 4.4 API 详情

| 方法 | 路径 | 说明 |
|------|------|------|
| `POST` | `/api/v1/translation/start` | body `{novel_id}` → 建 job(queued) + enqueue → 返回 `{job_id, status}` |
| `GET` | `/api/v1/translation/jobs/{id}` | detail：status + 进度 + 子阶段 + 错误 |
| `GET` | `/api/v1/translation/jobs?page=&per_page=` | 分页列表（仅当前用户） |
| `POST` | `/api/v1/translation/jobs/{id}/cancel` | status→cancelled + 触发 cancel_token |
| `DELETE` | `/api/v1/translation/jobs/{id}` | 删 job 记录（保留译文，见 4.7） |

### 4.5 鉴权与归属

复用现有 `AuthUser` extractor（其他模块惯例）：
- `start`：校验 `novel.user_id == auth_user.id`
- `jobs` 列表：`WHERE user_id = auth_user.id`
- `cancel` / `delete` / `detail`：校验 `job.user_id == auth_user.id`，否则 403

### 4.6 去重（start）

查同 novel 是否已有 `queued/running/bootstrap/translating` 的 premium job → 有则返回已有 `job_id`（不重建），避免重复入队。

### 4.7 取消（含 resume 改造）

- `POST cancel` → 校验归属 → `UPDATE status='cancelled'` + 触发 per-job cancel_token
- **`resume()` 必须改造**：在 chapter 循环 / section 循环里加 cancel 检查点，token 触发就提前返回（status 保持 cancelled）。当前 resume 不检查 token，会一直跑到完。
- per-job cancel_token：`resume(novel_id, opts, cancel_token)` 接受参数，或 `HashMap<job_id, CancellationToken>` 注册表。

### 4.8 删除（语义 A）

`DELETE` → 校验归属 → job 必须 `done/failed/cancelled`（不能删 running）→ 删 `translation_jobs` 那行。
**译文/章节数据保留**（`chapter_sections.translation_text/status`、`chapters.translation_text` 不动）。用户可重新 `start` 续跑。

### 4.9 进度返回（GET detail）

从 DB 实时统计（不存冗余进度字段）：
```json
{
  "job_id": "...",
  "status": "translating",
  "novel_id": "...",
  "progress": {
    "chapters": { "total": 4, "translated": 3 },
    "sections": { "total": 137, "translated": 117 }
  },
  "error": null
}
```

### 4.10 错误处理

| 层级 | 处理 |
|------|------|
| 段失败（parse retry 耗尽等）| `section.translation_status=failed`，章 `qa_failed`，不阻塞 job |
| job 失败（resume 整体 Err）| worker catch → `status=failed` + `tracing::error!`（task_id 关联，不入 DB）|
| **worker panic**（resume 内 unwrap/越界等）| `catch_unwind` 捕获 → `status=failed` + error 日志，**worker task 存活继续**（不卡 running、不杀进程）|

> `catch_unwind` 包 handler：`AssertUnwindSafe(handler(id)).catch_unwind().await`，`Err` 分支标 failed + log。worker task 不死，继续 loop 接下个 job。仅在 `panic=unwind`（默认）下有效。

### 4.11 日志可观测性（格式化 file + trace_id / task_id）

参考 `examples/premium.rs` 的日志模式（JSON file + ChronoLocal 本地时区 timer），服务化 main.rs 改造：

**输出**：
- **file**（JSON 格式 + ChronoLocal timer，tracing_appender daily rolling）—— 持久化，`jq` / `rg` 可查
- **console**（pretty 格式，开发可读）
- main.rs 当前只有 stderr console，加 file layer

**trace_id（请求级，跟踪一次 HTTP 请求）**：
- axum middleware：每请求生成 `trace_id = uuid`（或读 `X-Request-Id` header），建 `tracing::info_span!("http_request", trace_id = %id)`
- 后续 handler/middleware 日志自动带 trace_id（span 上下文传播）
- 响应 header 返回 `X-Request-Id`

**task_id（任务级，跟踪一次 job 生命周期）**：
- worker 跑 job 时建 `tracing::info_span!("task", task_id = %job_id)`，resume 在 span 内
- resume 内部日志自动带 task_id
- start 接口创建 job 后日志也带 task_id（= job_id）—— 跨 HTTP 请求与 worker 的关联

**过滤示例**：
```bash
rg '"trace_id":"<uuid>"' logs/app.log   # 查一次请求的全链路
rg '"task_id":"tj_xxx"' logs/app.log    # 查一次任务的全程（bootstrap + 翻译）
```

**配置**：
- `log_file` 路径（默认 `./logs/app.log`）
- `log_level`（已有）

## 5. 配置

`config.rs` 新增：
```toml
[premium]
worker_count = 2          # worker 池大小，默认 2
# channel 容量固定 64（背压），不暴露
```

## 6. main.rs 启动流程

```
tracing init → tokio runtime
  → 恢复未完成 job（扫 running/bootstrap/translating → reset queued → enqueue）
  → spawn worker 池（N 个，共享 channel + state.llm）
  → 启动 web server
```

## 7. 涉及文件 / 改造点

| 文件 | 改动 |
|------|------|
| `translation/mod.rs` | 新增 `pub mod service; pub mod routes; pub mod worker;` |
| `translation/service.rs`（新建）| HTTP handlers：start / detail / list / cancel / delete |
| `translation/routes.rs`（新建）| translation_routes() 挂载 |
| `translation/worker.rs`（新建）| `JobQueue` 封装 + worker 启动 + 重启恢复扫表 + `catch_unwind` 兜 panic + `task_id` span |
| `middleware/trace.rs`（新建）| trace_id middleware（每请求生成 uuid + `info_span` + `X-Request-Id` 响应头）|
| `premium/mod.rs` | `resume()` 加 `cancel_token` 参数 + 循环内 cancel 检查点 + `task_id` span |
| `premium/orchestrator.rs` | `resume_chapter_loop` / `translate_chapter` 加 cancel 检查点 |
| `premium/bootstrap/mod.rs` | `do_bootstrap` 加 cancel 检查点 |
| `state.rs` | 加 `job_queue: Arc<JobQueue>` 字段 |
| `config.rs` | 加 `premium_worker_count` + `log_file` |
| `main.rs` | tracing init 加 file layer（JSON + ChronoLocal）+ 启动恢复 + spawn worker 池 |
| `app.rs` | merge `translation_routes()` + 挂载 trace_id middleware |
| `contants/mod.rs` | `premium_job_status` 加 `QUEUED / RUNNING / CANCELLED / FAILED`（如缺） |

## 8. 测试策略

| 测试 | 验证 |
|------|------|
| `JobQueue` 多 worker 消费 | enqueue 多 job，N worker 各自处理，无重复 |
| 去重（start） | 同 novel 已有 queued job → 返回已有，不重建 |
| 归属校验 | 非 owner 访问 job → 403 |
| 取消 | cancel 后 resume 在检查点停止，status=cancelled |
| 删除 | 只删 job 记录，章节/译文保留 |
| 重启恢复 | 模拟 running job → reset queued → 重新入队 |
| 进度统计 | chapters/sections 计数正确 |
| worker panic 恢复 | handler panic 后 job=failed、worker 存活继续接下个 job |
| trace_id / task_id 传播 | 请求日志带 trace_id、任务日志带 task_id，可按 id 过滤 |

## 9. 不在本期范围

- SSE 实时推送（轮询先行）
- 失败详情入 DB
- 多实例 / 分布式调度
- 显式 retry 接口（删 job + 重新 start 即重跑）
