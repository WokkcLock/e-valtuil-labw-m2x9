# 翻译调度全景指南

> 从用户操作视角出发，梳理每一步如何触发 LLM 翻译调用。

## 核心架构概览

```
用户操作 → API Handler → 入队 translation_jobs(queued) → Worker 轮询(2s) → 限流器 → LLM Provider → 缓存写入
                                        ↑                                         ↓
                              reader/update_progress 自动触发            translation_results 表
                              translation/prefetch 手动触发
                              novel/upload 上传时自动触发第一章
```

**关键文件索引：**

| 文件 | 职责 |
|------|------|
| `server/src/modules/novel/handlers.rs` | 上传小说 → 自动语言检测 + 第一章翻译 |
| `server/src/modules/reader/handlers.rs` | 阅读进度上报 → 自动触发预取 |
| `server/src/modules/translation/handlers.rs` | 手动预取、重译、术语表、翻译状态查询 |
| `server/src/modules/translation/jobs.rs` | 后台 Worker 主循环、Job 队列、retry 收敛逻辑 |
| `server/src/modules/translation/service.rs` | 翻译编排：缓存查找 → 上下文构建 → LLM 调用 → 缓存写入 |
| `server/src/modules/translation/cache.rs` | 双层缓存：L1 moka 内存 + L2 SQLite |
| `server/src/modules/translation/rate_limiter.rs` | 并发信号量 + 令牌桶限流 |
| `server/src/modules/translation/providers/openai_chat.rs` | OpenAI ChatCompletions API 调用 |

---

## 场景 1：用户上传小说

**接口：** `POST /api/v1/novels/upload`
**Handler：** `upload_novel()` → `server/src/modules/novel/handlers.rs:29`

### 触发链路

```
upload_novel()
  ├── 1. 解析文件 (EPUB) → 写入 novels + chapters + chapter_sections 表
  ├── 2. 自动入队第一章翻译 job ← ─── 直接调用 LLM 的入口
  │      └── INSERT translation_jobs
  │           status="queued", job_kind="prefetch_chapters"
  │           workset_json=[first_chapter_id], attempt_total=1, attempt_done=0
  │          → Worker 2s 内轮询到，claim 并执行
  └── 3. tokio::spawn → detect_novel_language() ← ─── 第二次 LLM 调用
         └── 从小说中部采样 ~500 字符
             → 调用 LLM 识别语言
             → UPDATE novels.source_language
```

**LLM 调用次数：**
- 语言检测：1 次（fire-and-forget，异步不阻塞上传响应）
- 第一章翻译：N 次（N = 第一章 section 数量，由 Worker 异步消费）

---

## 场景 2：用户手动发起全本预取翻译

**接口：** `POST /api/v1/translation/prefetch`
**Handler：** `prefetch_translate()` → `server/src/modules/translation/handlers.rs:143`

### 触发链路

```
prefetch_translate(request { novel_id, chapter_start_index?, chapter_end_index? })
  ├── 去重检查：查询该 novel 是否已有 queued/running/retrying 的 job
  │   └── 有 → 直接返回现有 job_id，不重复入队
  └── 无 → 解析章节范围为 chapter_id 列表
      → INSERT translation_jobs
          status="queued", job_kind="prefetch_chapters"
          workset_json=[chapter_ids], attempt_total=len, attempt_done=0
      → Worker 轮询消费
```

**不直接调用 LLM**，仅入队。Worker 消费时才调用 LLM。

---

## 场景 3：用户阅读时自动触发预取

**接口：** `PUT /api/v1/novels/{novel_id}/progress`
**Handler：** `update_progress()` → `server/src/modules/reader/handlers.rs:105`

### 触发链路

```
update_progress(request { chapter_index, scroll_y })
  ├── 1. 更新/插入 reading_progress 表 (UPSERT)
  └── 2. tokio::spawn → trigger_prefetch()
         ├── 去重检查：同 novel 是否有活跃 job
         └── 无活跃 job → 解析后续章节范围为 chapter_id 列表
             → INSERT translation_jobs
                 status="queued", job_kind="prefetch_chapters"
                 workset_json=[chapter_ids], attempt_total=len, attempt_done=0
             → Worker 消费
```

**触发条件：** 每次前端上报阅读进度时，自动为后续 `prefetch_window_size` 章节创建翻译 job。
**注意：** `trigger_prefetch()` 是 fire-and-forget，不阻塞进度上报响应。

---

## 场景 4：用户手动重译

**接口：** `POST /api/v1/translation/retranslate`
**Handler：** `retranslate()` → `server/src/modules/translation/handlers.rs:199`

### 触发链路

```
retranslate(request { novel_id, section_id? | chapter_id? + selection_start/end })
  │
  ├── Mode A: 按 section_id 重译
  │   ├── cache.invalidate_by_section(section_id)
  │   └── create_retranslate_job([section_id])
  │       └── INSERT translation_jobs
  │           status="queued", job_kind="retranslate_sections"
  │           workset_json=[section_id], attempt_total=1, attempt_done=0
  │
  └── Mode B: 按文本选区重译（先拆分 section）
      ├── UTF-8 边界校验 + 最小粒度检查 (≥20 chars)
      ├── execute_split() — 事务中拆分 section
      └── create_retranslate_job(affected_section_ids)
          └── INSERT translation_jobs
              status="queued", job_kind="retranslate_sections"
              workset_json=[section_ids], attempt_total=len, attempt_done=0
```

**Worker 消费重译 job 时：** 缓存已被清除，所以会重新调用 LLM。

---

## 场景 5：用户查询翻译状态/获取翻译内容

**这些接口不触发 LLM 调用，仅读取数据库/缓存。**

### 5a. 查询章节 section 翻译状态

**接口：** `GET /api/v1/novels/{novel_id}/chapters/{chapter_id}/sections`
**Handler：** `get_sections()` → `server/src/modules/translation/handlers.rs:386`

对每个 section 查 `translation_results` 表判断状态：`ready` / `translating` / `none`。

### 5b. 获取章节完整翻译

**接口：** `GET /api/v1/translation/chapter/{chapter_id}`
**Handler：** `get_chapter_translation()` → `server/src/modules/translation/handlers.rs:496`

查询所有 section 的 `translation_results`，拼接返回。任一 section 未就绪返回 409。

### 5c. 批量 section 状态

**接口：** `POST /api/v1/translation/sections/status`
**Handler：** `batch_sections_status()` → 批量查询多个 section 的翻译状态。

### 5d. 查询 Job 状态

**接口：** `GET /api/v1/translation/jobs/{job_id}`
**Handler：** `get_job_status()` → 查询 job 的 status / attempt_done / attempt_total / retry_count / last_error_code / last_error_message。

---

## 场景 6：用户管理术语表 (Glossary)

### 不触发 LLM，但影响后续翻译结果

**接口：**
- `GET /api/v1/translation/glossary` — 列表
- `POST /api/v1/translation/glossary` — 创建
- `PUT /api/v1/translation/glossary/{entry_id}` — 更新
- `DELETE /api/v1/translation/glossary/{entry_id}` — 删除

**影响机制：** Glossary 变更后不自动失效缓存。翻译时 `compute_glossary_version()` 基于当前条目内容计算哈希值作为 `glossary_version`，缓存 key 中包含此值。当 glossary 内容变化后：
- **新 section 翻译**：新 glossary_version → cache miss → 用新术语表重新翻译
- **已翻译 section**：缓存中存的是旧 glossary_version 的结果，仍然命中旧缓存，**不会自动重译**

---

## 场景 7：用户手动检测/修改语言

**接口：** `POST /api/v1/novels/{novel_id}/detect-language`
**Handler：** `detect_novel_language()` → `server/src/modules/translation/handlers.rs:660`

直接同步调用 LLM（经限流器），不经过 Worker。采样 ~500 字符让 LLM 判断语言。

**接口：** `PUT /api/v1/novels/{novel_id}/language`
**Handler：** `update_novel_language()` → 直接修改 `novels.source_language`，不调用 LLM。

---

## Worker 内部执行流程

**启动：** `main.rs` 中 `tokio::spawn(run_worker(...))`
**入口：** `run_worker()` → `server/src/modules/translation/jobs.rs:124`

```
run_worker()
  └── loop (tokio::select!)
      ├── cancel token → recover_running_jobs() → 所有 running 改回 queued
      └── sleep 2s → poll_and_execute()
          │
          ├── 1. queue.claim_next(db)
          │   ├── 快路径: 内存缓冲区 pop_front
          │   └── 慢路径: 从 DB 批量拉取 queued/retrying jobs → CAS 改 running → 入缓冲区
          │
          ├── 2. 解析 workset_json → target_ids
          │
          ├── 3. 按 job_kind 分支执行
          │   ├── prefetch_chapters → 按章节展开，逐章翻译
          │   └── retranslate_sections → 直接翻译目标 section
          │
          ├── 4. 每个 target 执行
          │   └── TranslationService::translate_section()
          │       ├── 查缓存 (L1 moka → L2 SQLite)
          │       │   └── 命中 → 直接返回，不调用 LLM
          │       ├── 构建 system_prompt + glossary + context_before
          │       └── call_with_retry() — 最多 3 次指数退避
          │           └── 每次尝试: acquire rate_limiter → provider.translate()
          │               → 成功: 写缓存，返回
          │               → 失败: 等待 delay, 重试
          │
          ├── 5. 每个 target 完成 → update_progress(attempt_done += 1)
          │
          └── 6. 所有 target 完成 → finalize_job(failed_ids)
              ├── failed_ids 为空 → done
              ├── failed_ids 非空 且 retry_count < max_retries
              │   → 原子更新: workset_json=failed_ids, attempt_total=len(failed_ids)
              │     attempt_done=0, retry_count+=1, status=retrying
              │   → Worker 下次 claim 时仅处理失败子集（收敛）
              └── failed_ids 非空 且 retry_count >= max_retries
                  → status=failed, last_error_code="retry_exhausted"
```

---

## 限流机制

**位置：** `server/src/modules/translation/rate_limiter.rs`

两层保护：
1. **并发信号量** (`Semaphore`)：限制同时进行的 LLM 请求数（`max_concurrency`）
2. **令牌桶** (`TokenBucket`)：限制每分钟请求数（`max_burst` + `per_minute`）

`acquire()` 流程：先拿信号量 → 再拿令牌（不足则 sleep 等待补充）→ 返回 permit（drop 释放信号量）。

---

## 缓存机制

**位置：** `server/src/modules/translation/cache.rs`

**缓存 Key 组成：** `{ section_id, source_text_hash, prompt_version, direction }`

**两层：**
- **L1** — moka 内存缓存（进程重启丢失）
- **L2** — `translation_results` SQLite 表（持久化）

**失效策略：**
- `invalidate(section_id)` — 按 section 失效
- `invalidate_by_section(section_id)` — 同上
- `invalidate_by_novel(novel_id)` — 按小说失效全部
- **glossary 变更不主动失效**，通过 key 中 `glossary_version` 自然淘汰

---

## 完整 API 路由表（翻译相关）

| 方法 | 路径 | 触发 LLM | 说明 |
|------|------|----------|------|
| `POST` | `/novels/upload` | 间接（入队+异步检测） | 上传自动翻译第一章 + 检测语言 |
| `POST` | `/translation/prefetch` | 间接（入队） | 手动批量翻译 |
| `POST` | `/translation/retranslate` | 间接（入队） | 重译指定 section |
| `PUT` | `/novels/{id}/progress` | 间接（入队） | 阅读进度上报触发预取 |
| `POST` | `/novels/{id}/detect-language` | **直接** | 同步调用 LLM 检测语言 |
| `GET` | `/translation/jobs/{id}` | 否 | 查询 job 状态 |
| `GET` | `/translation/chapter/{id}` | 否 | 获取章节翻译 |
| `GET` | `/novels/{id}/chapters/{id}/sections` | 否 | 查询 section 翻译状态 |
| `POST` | `/translation/sections/status` | 否 | 批量查询状态 |
| `GET` | `/translation/glossary` | 否 | 列表术语表 |
| `POST` | `/translation/glossary` | 否 | 创建术语条目 |
| `PUT` | `/translation/glossary/{id}` | 否 | 更新术语条目 |
| `DELETE` | `/translation/glossary/{id}` | 否 | 删除术语条目 |
| `GET` | `/translation/stale-sections` | 否 | 查询过期 section |
| `GET` | `/novels/{id}/language` | 否 | 获取小说语言设置 |
| `PUT` | `/novels/{id}/language` | 否 | 手动设置语言 |
