# SSE Translation Events Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用 SSE (Server-Sent Events) 替代前端轮询，Worker 在翻译完成时通过 EventBus 主动推送通知，前端用 EventSource 监听后调现有 API 拉数据。

**Architecture:** 后端新增 `EventBus`（封装 `tokio::sync::broadcast`），存入 AppState。Worker 在 section/title 完成和 job 状态变化时 publish 事件。新增 SSE 端点订阅 EventBus 按 novel_id 过滤推送。前端用原生 EventSource 替代 setInterval 轮询。

**Tech Stack:** `tokio::sync::broadcast` + `tokio-stream` + Axum SSE response（后端）；浏览器原生 `EventSource` API（前端）

---

## File Structure

| 文件 | 动作 | 职责 |
|------|------|------|
| `server/Cargo.toml` | Modify | 添加 `tokio-stream` 依赖 |
| `server/src/modules/translation/events.rs` | Create | TranslationEvent + EventBus 定义 |
| `server/src/modules/translation/mod.rs` | Modify | 注册 events 模块 |
| `server/src/state.rs` | Modify | AppState 添加 event_bus 字段 |
| `server/src/main.rs` | Modify | Worker spawn 传入 EventBus |
| `server/src/modules/translation/jobs.rs` | Modify | Worker 关键点 publish 事件 |
| `server/src/modules/translation/handlers.rs` | Modify | 新增 SSE handler |
| `server/src/modules/translation/routes.rs` | Modify | 注册 SSE 路由 |
| `web/src/stores/translation.ts` | Modify | SSE 连接管理，移除轮询 |
| `web/src/pages/ReaderPage.vue` | Modify | 移除 tocRefreshTimer，SSE 驱动 |

---

### Task 1: 添加 tokio-stream 依赖

**Files:**
- Modify: `server/Cargo.toml:38`

- [ ] **Step 1: 添加依赖**

在 `server/Cargo.toml` 的 `[dependencies]` 中，`futures = "0.3"` 之后添加：

```toml
tokio-stream = "0.1"
```

- [ ] **Step 2: 验证编译**

Run: `cd /Users/Admin/CtData/code/rust/pro/elab-rs/server && cargo check 2>&1 | tail -5`
Expected: `Finished` 无报错

---

### Task 2: 创建 EventBus 模块

**Files:**
- Create: `server/src/modules/translation/events.rs`
- Modify: `server/src/modules/translation/mod.rs:1-10`

- [ ] **Step 1: 创建 events.rs**

创建 `server/src/modules/translation/events.rs`：

```rust
use serde::Serialize;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind")]
pub enum TranslationEventKind {
    SectionCompleted { section_id: String, chapter_id: String },
    TitleCompleted { chapter_id: String },
    JobProgress { job_id: String, done: i64, total: i64 },
    JobCompleted { job_id: String, status: String },
}

#[derive(Debug, Clone)]
pub struct TranslationEvent {
    pub novel_id: String,
    pub kind: TranslationEventKind,
}

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<TranslationEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _rx) = broadcast::channel(capacity);
        Self { tx }
    }

    pub fn publish(&self, event: TranslationEvent) {
        if let Err(e) = self.tx.send(event) {
            tracing::warn!("event publish failed (no receivers or full): {}", e);
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<TranslationEvent> {
        self.tx.subscribe()
    }
}
```

- [ ] **Step 2: 注册模块**

在 `server/src/modules/translation/mod.rs` 添加 `pub mod events;`：

```rust
pub mod cache;
pub mod events;
pub mod handlers;
pub mod jobs;
pub mod models;
pub mod providers;
pub mod rate_limiter;
pub mod routes;
pub mod service;
pub mod splitter;
```

- [ ] **Step 3: 验证编译**

Run: `cd /Users/Admin/CtData/code/rust/pro/elab-rs/server && cargo check 2>&1 | tail -5`
Expected: `Finished` 无报错

---

### Task 3: EventBus 集成到 AppState

**Files:**
- Modify: `server/src/state.rs`
- Modify: `server/src/main.rs`

- [ ] **Step 1: AppState 添加 event_bus 字段**

修改 `server/src/state.rs`，添加 import 和字段：

```rust
use crate::config::Config;
use crate::middleware::rate_limit::RateLimiter;
use crate::modules::translation::cache::TranslationCache;
use crate::modules::translation::events::EventBus;
use crate::modules::translation::rate_limiter::{LlmRateLimiter, SharedLlmRateLimiter};
use sea_orm::DatabaseConnection;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub config: Arc<Config>,
    pub translation_cache: Arc<TranslationCache>,
    pub rate_limiter: Arc<RateLimiter>,
    pub llm_rate_limiter: SharedLlmRateLimiter,
    pub cancel_token: tokio_util::sync::CancellationToken,
    pub event_bus: EventBus,
}

impl AppState {
    pub fn new(db: DatabaseConnection, config: Config) -> Self {
        let translation_cache = Arc::new(TranslationCache::new(
            db.clone(),
            config.cache_l1_enabled,
            config.cache_l1_capacity,
            config.cache_l1_ttl_seconds,
        ));

        let rate_limiter = Arc::new(RateLimiter::new(
            config.rate_limit_login_per_min,
            config.rate_limit_upload_per_min,
            config.rate_limit_translate_per_min,
        ));

        let llm_rate_limiter = Arc::new(LlmRateLimiter::new(
            config.llm_rate_limit_burst,
            config.llm_rate_limit_per_min,
            config.llm_max_concurrency as usize,
        ));

        Self {
            db,
            config: Arc::new(config),
            translation_cache,
            rate_limiter,
            llm_rate_limiter,
            cancel_token: tokio_util::sync::CancellationToken::new(),
            event_bus: EventBus::new(256),
        }
    }
}
```

- [ ] **Step 2: main.rs Worker spawn 传入 event_bus**

修改 `server/src/main.rs` 中的 worker spawn 块（约第 85-101 行），将 `event_bus` 传入 `run_worker`：

```rust
        // Spawn translation worker
        {
            let worker_db = state.db.clone();
            let worker_cache = (*state.translation_cache).clone();
            let worker_config = (*state.config).clone();
            let worker_limiter = state.llm_rate_limiter.clone();
            let worker_cancel = state.cancel_token.clone();
            let worker_event_bus = state.event_bus.clone();
            tokio::spawn(async move {
                crate::modules::translation::jobs::run_worker(
                    worker_db,
                    worker_cache,
                    worker_config,
                    worker_limiter,
                    worker_cancel,
                    worker_event_bus,
                )
                .await;
            });
        }
```

- [ ] **Step 3: 验证编译（预期失败——run_worker 签名未改）**

Run: `cd /Users/Admin/CtData/code/rust/pro/elab-rs/server && cargo check 2>&1 | tail -10`
Expected: 编译错误，`run_worker` 参数数量不匹配

---

### Task 4: Worker 签名更新 + 事件发布

**Files:**
- Modify: `server/src/modules/translation/jobs.rs`

这是最大的改动。需要：1) 更新 `run_worker` 签名接收 EventBus；2) 向下传递到 `poll_and_execute` 和各 execute 函数；3) 在关键点 publish 事件。

- [ ] **Step 1: 更新 run_worker 签名和 poll_and_execute 传递**

在 `server/src/modules/translation/jobs.rs` 顶部添加 import：

```rust
use crate::modules::translation::events::{EventBus, TranslationEvent, TranslationEventKind};
```

修改 `run_worker` 签名，添加 `event_bus: EventBus` 参数：

```rust
pub async fn run_worker(
    db: DatabaseConnection,
    cache: TranslationCache,
    config: Config,
    llm_limiter: SharedLlmRateLimiter,
    cancel: CancellationToken,
    event_bus: EventBus,
) {
    tracing::info!("translation worker started");

    // 启动时恢复上次异常退出遗留的 running job（Ctrl-C 等场景）
    recover_running_jobs(&db).await;

    let queue = JobQueue::new(JOB_BATCH_SIZE);

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                tracing::info!("translation worker shutting down, recovering running jobs");
                recover_running_jobs(&db).await;
                break;
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                if let Err(e) = poll_and_execute(&db, &cache, &config, &llm_limiter, &queue, &event_bus).await {
                    tracing::error!("worker poll error: {:?}", e);
                }
            }
        }
    }
}
```

修改 `poll_and_execute` 签名添加 `event_bus: &EventBus`，并向下传递：

```rust
async fn poll_and_execute(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    config: &Config,
    llm_limiter: &SharedLlmRateLimiter,
    queue: &JobQueue,
    event_bus: &EventBus,
) -> Result<(), sea_orm::DbErr> {
```

在 `poll_and_execute` 内部，将 `event_bus` 传递到两个 execute 函数调用：

```rust
    match job.job_kind.as_str() {
        "prefetch_chapters" => {
            execute_prefetch_chapters(
                db,
                cache,
                llm_limiter,
                &job,
                &target_ids,
                &source_lang,
                &target_lang,
                &model,
                temperature,
                &extra_params,
                &provider_cfg,
                max_concurrent,
                event_bus,
            )
            .await?;
        }
        "retranslate_sections" => {
            execute_retranslate_sections(
                db,
                cache,
                llm_limiter,
                &job,
                &target_ids,
                &source_lang,
                &target_lang,
                &model,
                temperature,
                &extra_params,
                &provider_cfg,
                max_concurrent,
                event_bus,
            )
            .await?;
        }
```

- [ ] **Step 2: 更新 execute_prefetch_chapters 签名和事件发布**

添加 `event_bus: &EventBus` 参数到签名末尾。在以下位置 publish 事件：

**Title 翻译完成后**（在 `entities::chapters::Entity::update_many().exec(db).await?;` 之后）：

```rust
                    Ok(translated) => {
                        entities::chapters::Entity::update_many()
                            .col_expr(
                                entities::chapters::Column::TranslatedTitle,
                                Expr::value(translated),
                            )
                            .filter(entities::chapters::Column::Id.eq(chapter_id))
                            .exec(db)
                            .await?;
                        event_bus.publish(TranslationEvent {
                            novel_id: job.novel_id.clone(),
                            kind: TranslationEventKind::TitleCompleted {
                                chapter_id: chapter_id.clone(),
                            },
                        });
                    }
```

**Section 翻译完成后**（在 `tasks.join_next().await` 循环内，成功的分支）：

在 `while let Some(res) = tasks.join_next().await` 循环中，成功路径添加：

```rust
                Ok((_sec_id, result)) => {
                    if let Err(e) = result {
                        chapter_failed = true;
                        last_error = Some(format!("{:?}", e));
                        tracing::warn!(
                            "worker translate error for section {}: {:?}",
                            _sec_id,
                            e
                        );
                    } else {
                        // section 翻译成功，publish 事件
                        event_bus.publish(TranslationEvent {
                            novel_id: job.novel_id.clone(),
                            kind: TranslationEventKind::SectionCompleted {
                                section_id: _sec_id.clone(),
                                chapter_id: chapter_id.clone(),
                            },
                        });
                    }
                }
```

**update_progress 调用后** publish job_progress（在 `update_progress(db, &job.id, attempt_done).await?;` 之后）：

```rust
        attempt_done += 1;
        update_progress(db, &job.id, attempt_done).await?;
        event_bus.publish(TranslationEvent {
            novel_id: job.novel_id.clone(),
            kind: TranslationEventKind::JobProgress {
                job_id: job.id.clone(),
                done: attempt_done,
                total,
            },
        });
```

- [ ] **Step 3: 更新 execute_retranslate_sections 签名和事件发布**

添加 `event_bus: &EventBus` 参数到签名末尾。

**Title 翻译完成后**（在 `exec(db).await?;` 之后）：

在 retranslate_sections 的 title 翻译循环中，成功后添加：

```rust
                if let Ok(translated) = service
                    .translate_title(
                        title,
                        source_lang,
                        target_lang,
                        model,
                        temperature,
                        extra_params,
                    )
                    .await
                {
                    entities::chapters::Entity::update_many()
                        .col_expr(
                            entities::chapters::Column::TranslatedTitle,
                            Expr::value(translated),
                        )
                        .filter(entities::chapters::Column::Id.eq(ch_id))
                        .exec(db)
                        .await?;
                    event_bus.publish(TranslationEvent {
                        novel_id: job.novel_id.clone(),
                        kind: TranslationEventKind::TitleCompleted {
                            chapter_id: ch_id.clone(),
                        },
                    });
                }
```

**Section 翻译完成后**（在 `tasks.join_next().await` 循环内，成功路径）：

```rust
            Ok((sec_id, result)) => {
                if let Err(e) = result {
                    failed_ids.push(sec_id.clone());
                    last_error = Some(format!("{:?}", e));
                    tracing::warn!("retranslate error for section {}: {:?}", sec_id, e);
                } else {
                    event_bus.publish(TranslationEvent {
                        novel_id: job.novel_id.clone(),
                        kind: TranslationEventKind::SectionCompleted {
                            section_id: sec_id.clone(),
                            chapter_id: sections.iter().find(|s| s.id == sec_id).map(|s| s.chapter_id.clone()).unwrap_or_default(),
                        },
                    });
                }
            }
```

**update_progress 调用后** publish job_progress：

```rust
        attempt_done += 1;
        update_progress(db, &job.id, attempt_done).await?;
        event_bus.publish(TranslationEvent {
            novel_id: job.novel_id.clone(),
            kind: TranslationEventKind::JobProgress {
                job_id: job.id.clone(),
                done: attempt_done,
                total,
            },
        });
```

- [ ] **Step 4: finalize_job 中 publish job_completed**

在 `finalize_job` 函数开头添加 `event_bus: &EventBus` 参数。

在 `failed_ids.is_empty()` 分支的 `finish_job` 调用之后添加：

```rust
        finish_job(db, &job.id, "done", total, None, None).await?;
        event_bus.publish(TranslationEvent {
            novel_id: job.novel_id.clone(),
            kind: TranslationEventKind::JobCompleted {
                job_id: job.id.clone(),
                status: "done".to_string(),
            },
        });
```

在 `retrying` 分支中不 publish（job 还在进行中）。

在 `failed` 分支（retry exhausted）的 `finish_job` 调用之后添加：

```rust
        finish_job(db, &job.id, "failed", attempt_done, last_error.as_deref(), Some("retry_exhausted")).await?;
        event_bus.publish(TranslationEvent {
            novel_id: job.novel_id.clone(),
            kind: TranslationEventKind::JobCompleted {
                job_id: job.id.clone(),
                status: "failed".to_string(),
            },
        });
```

同步更新 `poll_and_execute` 和 `execute_*` 函数中所有 `finalize_job` 调用，添加 `event_bus` 参数。

- [ ] **Step 5: 验证编译**

Run: `cd /Users/Admin/CtData/code/rust/pro/elab-rs/server && cargo check 2>&1 | tail -10`
Expected: `Finished` 无报错

---

### Task 5: SSE Handler 和路由

**Files:**
- Modify: `server/src/modules/translation/handlers.rs`
- Modify: `server/src/modules/translation/routes.rs`

- [ ] **Step 1: 添加 SSE handler**

在 `server/src/modules/translation/handlers.rs` 顶部添加 imports：

```rust
use axum::response::sse::{Event, Sse};
use futures::stream::Stream;
use std::convert::Infallible;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
```

在文件末尾添加 SSE handler：

```rust
// --- SSE ---

#[derive(serde::Deserialize)]
pub struct SseQuery {
    pub novel_id: String,
}

pub async fn translation_events(
    State(state): State<AppState>,
    _auth_user: AuthUser,
    axum::extract::Query(query): axum::extract::Query<SseQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let novel_id = query.novel_id;
    let receiver = state.event_bus.subscribe();

    let stream = BroadcastStream::new(receiver).filter_map(move |result| {
        match result {
            Ok(event) => {
                if event.novel_id == novel_id {
                    let data = serde_json::to_string(&event.kind).unwrap_or_default();
                    let kind_str = match &event.kind {
                        TranslationEventKind::SectionCompleted { .. } => "section_completed",
                        TranslationEventKind::TitleCompleted { .. } => "title_completed",
                        TranslationEventKind::JobProgress { .. } => "job_progress",
                        TranslationEventKind::JobCompleted { .. } => "job_completed",
                    };
                    Some(Ok(Event::default().event(kind_str).data(data)))
                } else {
                    None
                }
            }
            Err(_) => None,
        }
    });

    Sse::new(stream).keep_alive(
        axum::response::sse::KeepAlive::new()
            .interval(std::time::Duration::from_secs(30))
            .text("ping"),
    )
}
```

在 `handlers.rs` 顶部添加 import：

```rust
use super::events::TranslationEventKind;
```

- [ ] **Step 2: 注册 SSE 路由**

修改 `server/src/modules/translation/routes.rs`，在 `Router::new()` 链中添加 SSE 路由（放在 `stale-sections` 路由之后）：

```rust
pub fn translation_routes() -> Router<AppState> {
    Router::new()
        .route("/translation/prefetch", post(handlers::prefetch_translate))
        .route("/translation/retranslate", post(handlers::retranslate))
        .route("/translation/jobs/{job_id}", get(handlers::get_job_status))
        .route(
            "/translation/glossary",
            get(handlers::list_glossary).post(handlers::create_glossary),
        )
        .route(
            "/translation/glossary/{entry_id}",
            put(handlers::update_glossary).delete(handlers::delete_glossary),
        )
        .route(
            "/translation/chapter/{chapter_id}",
            get(handlers::get_chapter_translation),
        )
        .route(
            "/translation/sections/status",
            post(handlers::batch_sections_status),
        )
        .route("/translation/stale-sections", get(handlers::stale_sections))
        .route("/translation/events", get(handlers::translation_events))
        .route(
            "/novels/{novel_id}/language",
            get(handlers::get_novel_language).put(handlers::update_novel_language),
        )
        .route(
            "/novels/{novel_id}/detect-language",
            post(handlers::detect_novel_language),
        )
        .route(
            "/novels/{novel_id}/chapters/{chapter_id}/sections",
            get(handlers::get_sections),
        )
}
```

- [ ] **Step 3: 验证编译**

Run: `cd /Users/Admin/CtData/code/rust/pro/elab-rs/server && cargo check 2>&1 | tail -10`
Expected: `Finished` 无报错

---

### Task 6: 前端 SSE 连接管理

**Files:**
- Modify: `web/src/stores/translation.ts`

- [ ] **Step 1: 重写 translation store**

用以下内容替换整个 `web/src/stores/translation.ts`：

```typescript
import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import { translationApi } from '../api/translation'
import type { TocItem } from '../api/reader'

export interface SectionData {
  id: string
  chapterIndex: number
  sourceTextScalarCount: number
  status: 'ready' | 'translating' | 'none'
  translatedText: string | null
  sourceText: string
}

function sliceByUnicodeScalars(chars: string[], start: number, end: number): string {
  return chars.slice(start, end).join('')
}

export const useTranslationStore = defineStore('translation', () => {
  const enabled = ref(false)
  const sections = ref<Map<string, SectionData>>(new Map())
  const staleCount = ref(0)
  const _dismissedBanner = ref(false)
  const _eventSource = ref<EventSource | null>(null)
  const _onSectionCompleted = ref<((sectionId: string) => void) | null>(null)
  const _onTitleCompleted = ref<(() => void) | null>(null)

  const sortedSections = computed(() =>
    Array.from(sections.value.values()).sort((a, b) => a.chapterIndex - b.chapterIndex),
  )

  const allReady = computed(() => {
    if (sections.value.size === 0) return true
    return Array.from(sections.value.values()).every((s) => s.status === 'ready')
  })

  const showStaleBanner = computed(
    () => enabled.value && staleCount.value > 0 && !_dismissedBanner.value,
  )

  function toggle() {
    enabled.value = !enabled.value
    if (!enabled.value) {
      clearSections()
    }
  }

  function clearSections() {
    sections.value.clear()
  }

  // --- SSE ---

  function connectSSE(novelId: string) {
    disconnectSSE()
    const es = new EventSource(`/api/v1/translation/events?novel_id=${encodeURIComponent(novelId)}`)

    es.addEventListener('section_completed', (e) => {
      try {
        const data = JSON.parse(e.data)
        const sec = sections.value.get(data.section_id)
        if (sec) {
          sec.status = 'ready'
        }
        refreshStatus(data.section_id ? [data.section_id] : []).catch(() => {})
      } catch {}
    })

    es.addEventListener('title_completed', () => {
      if (_onTitleCompleted.value) {
        _onTitleCompleted.value()
      }
    })

    es.addEventListener('job_progress', () => {
      // 预留
    })

    es.addEventListener('job_completed', (e) => {
      try {
        const data = JSON.parse(e.data)
        if (data.status === 'done' || data.status === 'failed') {
          // 兜底：全量刷新所有 section 状态
          const ids = Array.from(sections.value.keys())
          if (ids.length > 0) {
            refreshStatus(ids).catch(() => {})
          }
        }
      } catch {}
    })

    es.onopen = () => {
      // 重连后全量刷新，防止断线期间遗漏
      const ids = Array.from(sections.value.keys())
      if (ids.length > 0) {
        refreshStatus(ids).catch(() => {})
      }
    }

    es.onerror = () => {
      // EventSource 内置自动重连，无需处理
    }

    _eventSource.value = es
  }

  function disconnectSSE() {
    if (_eventSource.value) {
      _eventSource.value.close()
      _eventSource.value = null
    }
  }

  function setOnTitleCompleted(callback: (() => void) | null) {
    _onTitleCompleted.value = callback
  }

  // --- Data loading ---

  async function loadChapterSections(
    novelId: string,
    chapterId: string,
    chapterSourceText: string,
  ) {
    sections.value.clear()

    const res = await translationApi.getSections(novelId, chapterId)
    const { sections: sectionList } = res.data

    const ids: string[] = []
    for (const s of sectionList) {
      ids.push(s.id)
      sections.value.set(s.id, {
        id: s.id,
        chapterIndex: s.chapter_index,
        sourceTextScalarCount: s.source_text_scalar_count,
        status: s.translation_status,
        translatedText: null,
        sourceText: '',
      })
    }

    // Compute source texts by accumulating Unicode scalar offsets
    const sorted = Array.from(sections.value.values()).sort((a, b) => a.chapterIndex - b.chapterIndex)
    const chapterChars = Array.from(chapterSourceText)
    let offset = 0
    for (const sec of sorted) {
      sec.sourceText = sliceByUnicodeScalars(
        chapterChars,
        offset,
        offset + sec.sourceTextScalarCount,
      )
      offset += sec.sourceTextScalarCount
    }

    if (ids.length > 0) {
      await refreshStatus(ids)
    }
  }

  async function refreshStatus(sectionIds: string[]) {
    if (sectionIds.length === 0) return

    const res = await translationApi.batchSectionsStatus(sectionIds)
    for (const item of res.data.sections) {
      const sec = sections.value.get(item.id)
      if (sec) {
        sec.status = item.status
        sec.translatedText = item.translated_text ?? null
      }
    }
  }

  async function retranslateSection(novelId: string, sectionId: string) {
    const res = await translationApi.retranslate({
      novel_id: novelId,
      section_ids: [sectionId],
    })
    markTranslating(res.data.affected_section_ids)
  }

  async function retranslateSections(
    novelId: string,
    sectionIds: string[],
  ) {
    if (sectionIds.length === 0) return
    const res = await translationApi.retranslate({
      novel_id: novelId,
      section_ids: sectionIds,
    })
    markTranslating(res.data.affected_section_ids)
  }

  function markTranslating(sectionIds: string[]) {
    for (const id of sectionIds) {
      const sec = sections.value.get(id)
      if (sec) {
        sec.status = 'translating'
        sec.translatedText = null
      }
    }
  }

  async function loadStaleCount(novelId: string) {
    try {
      const res = await translationApi.getStaleSections(novelId)
      staleCount.value = res.data.stale_sections.length
    } catch {
      staleCount.value = 0
    }
  }

  async function retranslateAllStale(novelId: string) {
    try {
      const res = await translationApi.getStaleSections(novelId)
      const ids = res.data.stale_sections.map((s) => s.section_id)
      for (const id of ids) {
        await translationApi.retranslate({ novel_id: novelId, section_ids: [id] })
        markTranslating([id])
      }
    } catch {
      // silently fail
    }
  }

  function dismissBanner() {
    _dismissedBanner.value = true
  }

  return {
    enabled,
    sections,
    staleCount,
    sortedSections,
    allReady,
    showStaleBanner,
    toggle,
    clearSections,
    loadChapterSections,
    connectSSE,
    disconnectSSE,
    setOnTitleCompleted,
    retranslateSection,
    retranslateSections,
    loadStaleCount,
    retranslateAllStale,
    dismissBanner,
  }
})
```

- [ ] **Step 2: 验证前端类型检查**

Run: `cd /Users/Admin/CtData/code/rust/pro/elab-rs/web && npx vue-tsc --noEmit 2>&1 | tail -10`
Expected: 无报错（可能有 ReaderPage 的引用错误，下个 Task 修复）

---

### Task 7: ReaderPage 清理——移除轮询，接入 SSE

**Files:**
- Modify: `web/src/pages/ReaderPage.vue`

- [ ] **Step 1: 修改 script 部分的 import 和变量声明**

移除与轮询相关的代码（`tocRefreshTimer`、`startTocRefresh`、`stopTocRefresh`），SSE 逻辑由 translation store 管理。

将 `script setup` 中 `import` 之后的变量/函数区域替换为：

保留不变的部分：`tocOpen`、`displayTitle`、`sourceLanguage` 相关变量、`saveTimer`。

移除：`tocRefreshTimer`、`startTocRefresh`、`stopTocRefresh` 函数。

修改 `handleToggleTranslation`：

```typescript
async function handleToggleTranslation() {
  translationStore.toggle()
  if (translationStore.enabled && reader.currentChapter) {
    translationStore.connectSSE(reader.novelId)
    await loadTranslationData()
    await translationStore.loadStaleCount(reader.novelId)
    await refreshCurrentTitle()
  } else {
    translationStore.disconnectSSE()
  }
}
```

移除 `startTocRefresh()` 和 `stopTocRefresh()` 函数定义。

移除 `handleRetranslateSection` 和 `handleRetranslateSections` 中的 `translationStore.startPolling(...)` 调用（SSE 会自动收到事件）：

```typescript
async function handleRetranslateSection(sectionId: string) {
  await translationStore.retranslateSection(reader.novelId, sectionId)
}

async function handleRetranslateSections(sectionIds: string[]) {
  if (!reader.currentChapter) return
  await translationStore.retranslateSections(
    reader.novelId,
    sectionIds,
  )
}
```

在 `onMounted` 中，将 SSE 连接和 title callback 注册：

```typescript
onMounted(async () => {
  await reader.resumeReading(props.novelId, title)
  await Promise.all([loadTranslationData(), loadSourceLanguage()])
  saveTimer = setInterval(() => reader.saveProgress(), 3000)

  if (translationStore.enabled) {
    translationStore.connectSSE(reader.novelId)
    translationStore.setOnTitleCompleted(() => {
      reader.loadToc(reader.novelId, title)
      refreshCurrentTitle()
    })
  }
})
```

在 `onUnmounted` 中，移除 `stopTocRefresh()` 和 `translationStore.stopPolling()` 调用，改为 `translationStore.disconnectSSE()`：

```typescript
onUnmounted(() => {
  reader.saveProgress()
  translationStore.disconnectSSE()
  translationStore.setOnTitleCompleted(null)
  if (saveTimer) clearInterval(saveTimer)
})
```

同时在 `handleTocSelect` 和 `navigate` 中移除 `startTocRefresh()` 调用（不存在了）。

- [ ] **Step 2: 验证前端类型检查**

Run: `cd /Users/Admin/CtData/code/rust/pro/elab-rs/web && npx vue-tsc --noEmit 2>&1 | tail -10`
Expected: 无报错

---

### Task 8: 端到端验证

- [ ] **Step 1: 编译后端**

Run: `cd /Users/Admin/CtData/code/rust/pro/elab-rs/server && cargo build 2>&1 | tail -5`
Expected: `Finished` 无报错

- [ ] **Step 2: 编译前端**

Run: `cd /Users/Admin/CtData/code/rust/pro/elab-rs/web && npm run build 2>&1 | tail -10`
Expected: 构建成功

- [ ] **Step 3: 运行后端测试**

Run: `cd /Users/Admin/CtData/code/rust/pro/elab-rs/server && cargo test 2>&1 | tail -10`
Expected: 所有测试通过
