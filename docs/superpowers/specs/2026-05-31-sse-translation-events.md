# SSE Translation Events

## Goal

用 SSE (Server-Sent Events) 替代前端轮询，实现翻译状态变更的实时推送。前端不再定时轮询 section 状态和 TOC，而是由后端 Worker 在翻译完成时主动通知。

## Architecture

后端新增 EventBus（基于 `tokio::sync::broadcast`），Worker 在关键完成点发布事件。新增 SSE 端点订阅 EventBus，按 novel_id 过滤后推送给前端。前端用原生 `EventSource` 监听，收到通知后调现有 HTTP API 拉取最终数据。

## Tech Stack

- 后端：`tokio::sync::broadcast` + `tokio-stream` + Axum SSE response
- 前端：浏览器原生 `EventSource` API

---

## Event Types

4 种事件，纯通知信号，不携带完整业务数据：

| 事件类型 | 触发时机 | payload |
|---------|---------|---------|
| `section_completed` | 单个 section 翻译完成 | `{ section_id, chapter_id }` |
| `title_completed` | 章节 title 翻译完成 | `{ chapter_id }` |
| `job_progress` | job 的 attempt_done 递增 | `{ job_id, done, total }` |
| `job_completed` | 整个 job 结束（done/failed） | `{ job_id, status }` |

统一事件结构：

```rust
struct TranslationEvent {
    novel_id: String,
    kind: TranslationEventKind,
    payload: serde_json::Value,
}
```

## Backend

### 新增文件

| 文件 | 职责 |
|------|------|
| `server/src/modules/translation/events.rs` | TranslationEvent 定义 + EventBus（封装 broadcast channel） |

### EventBus

```rust
pub struct EventBus {
    tx: broadcast::Sender<TranslationEvent>,
}
```

- `EventBus::new(capacity)` — 创建 broadcast channel，capacity = 256
- `EventBus::publish(&self, event)` — Worker 调用，往 channel 发事件
- `EventBus::subscribe(&self) -> broadcast::Receiver` — SSE handler 调用

EventBus 存入 AppState，全局单例。

### SSE Endpoint

```
GET /api/v1/translation/events?novel_id={novel_id}
```

- 认证：复用现有 `AuthUser` 中间件（cookie session）
- 订阅 EventBus，按 `novel_id` 过滤事件，匹配的转为 SSE 格式推送
- 返回类型：`axum::response::Sse<impl Stream>`
- 连接断开时 receiver 自动 drop

### Worker Publish Points

在 `jobs.rs` 的 3 个位置插入 `event_bus.publish()`：

1. **section 翻译完成后** → `section_completed` + `job_progress`
2. **title 翻译完成后** → `title_completed`
3. **`finalize_job` 中** → `job_completed`

publish 失败（channel full / no receivers）不影响翻译流程，仅 log warn。

### Dependency

`Cargo.toml` 添加 `tokio-stream`。

## Frontend

### SSE Connection

在 `web/src/stores/translation.ts` 中新增：

- `connectSSE(novelId)` — 创建 `EventSource`，连接 SSE 端点
- `disconnectSSE()` — 关闭连接，清理引用
- 生命周期绑定翻译模式：开启翻译时 connect，关闭时 disconnect

### Event Handling

`EventSource.onmessage` 按 event type 分发：

| 收到事件 | 前端动作 |
|---------|---------|
| `section_completed` | 调 `refreshStatus([section_id])` 刷新单个 section |
| `title_completed` | 调 `reader.loadToc()` + `reader.loadChapter()` 刷新标题 |
| `job_progress` | 预留，当前无进度 UI |
| `job_completed` | 兜底：刷新所有相关 section 状态 |

### Reconnection

浏览器 EventSource 内置自动重连。`onopen` 回调中做一次全量 `refreshStatus`，防止断线期间遗漏事件。

### Removed Polling

| 原有定时器 | 处理方式 |
|-----------|---------|
| `_pollingTimer`（3s section 轮询） | 移除，由 `section_completed` 事件替代 |
| `tocRefreshTimer`（5s TOC 轮询） | 移除，由 `title_completed` 事件替代 |
| `saveTimer`（3s 阅读进度保存） | 保留不动，与翻译事件无关 |

## Out of Scope

- 阅读进度保存优化（debounce / pagehide）— 独立优化
- WebSocket — 不需要双向通信
- Redis Pub/Sub — 单进程架构不需要
- 事件回放 — 依赖 EventSource 自动重连 + API 兜底
- `job_progress` 的前端 UI — 当前无进度展示，预留事件即可
