# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

在线小说阅读网站。后端 Rust (Axum 0.8 + Sea-ORM + SQLite) + 前端 Vue 3 (TypeScript + Vite 8 + Tailwind CSS 4)。支持 EPUB/PDF 上传解析、AI 翻译（多 LLM provider）、跨设备阅读进度同步。单进程同时 serve API 和前端 SPA。

## Commands

```bash
# Backend
cd server && cargo build                    # 构建
cd server && cargo run                      # 启动服务 (需要 backend-config.toml)
cd server && cargo test                     # 运行所有测试
cd server && cargo test <test_name>         # 运行单个测试函数
BACKEND_CONFIG_PATH=/path/to/config.toml cargo run  # 指定配置文件

# Admin CLI
cd server && cargo run -- admin user create --email <email> --password <password>

# Frontend
cd web && npm ci && npm run dev             # 开发 (默认 5173 端口)
cd web && npm run build                     # 构建到 web/dist/

# Deploy (Container)
docker compose build                        # 三阶段构建 (Rust → Node → Debian)
docker compose up -d                        # 后台启动
docker compose logs -f app                  # 查看日志
```

## Architecture

### Config: TOML, not .env

**后端运行时配置从 `server/backend-config.toml` 读取**（TOML 格式），不再使用 `.env`。`.env` 仅用于 docker compose 编排变量（端口、UID、镜像源、bootstrap 用户）。搜索顺序：`BACKEND_CONFIG_PATH` 环境变量 → `./backend-config.toml` → `./server/backend-config.toml`。

### Logging: 本地时区

`main()` 是同步函数，tracing 在 tokio runtime 创建前初始化（`OffsetTime::local_rfc_3339()` 需要单线程环境获取本地 UTC 偏移量）。日志时间戳显示为本地时间。

### Backend (`server/src/`)

```
main.rs          → 同步入口：tracing 初始化 → tokio runtime → web server / admin CLI 分支；启动时 spawn 翻译 worker
app.rs           → build_router(): /api/v1 路由 + SPA fallback + CORS + rate limit middleware
config.rs        → Config struct (从 TOML 反序列化)，含多 LLM provider 配置
state.rs         → AppState: Db + Arc<Config> + TranslationCache + RateLimiter + CancellationToken + EventBus
error.rs         → AppError enum → ApiResponse<T> 统一 JSON 响应 { code, message, data }
db/mod.rs        → SQLite (WAL, FK enabled) + sqlx::migrate! 自动迁移
entities/        → Sea-ORM 生成的实体（对应数据库表）
middleware/       → rate_limit.rs: 按端点分级的令牌桶限流
storage.rs       → 文件存储辅助（上传目录、封面目录）
audit.rs         → 审计日志记录
modules/
  auth/          → 注册/登录/session cookie/邮箱验证码 (Argon2 哈希)
  novel/         → 文件上传、解析、封面提取
    parser/      → epub_parser (epub crate) + pdf_parser (pdf-extract crate)
  reader/        → 阅读进度 CRUD、章节内容获取
  translation/   → AI 翻译核心（最复杂模块）
    providers/   → TranslateProvider trait + openai_chat/openai_responses 实现
    service.rs   → 翻译编排、重试、glossary 上下文注入、标题翻译
    cache.rs     → L1 moka 内存缓存 + 数据库持久化
    events.rs    → EventBus (broadcast channel) + SSE 实时推送
    jobs.rs      → 后台翻译 worker (tokio::spawn)，含 retry 逻辑，publish 事件到 EventBus
    splitter.rs  → 文本分段逻辑
    rate_limiter.rs → LLM 调用专用限流 (信号量 + 令牌桶)
```

### API Convention

- 所有 API 在 `/api/v1/` 下，`/api/v1/health` 为健康检查
- 响应格式：`{ "code": 0, "message": "ok", "data": T }`（成功）或 `{ "code": 40000, "message": "...", "data": null }`（失败）
- 错误码：40000=BadRequest, 40100=Unauthorized, 40300=Forbidden, 40400=NotFound, 40900=Conflict, 50000=Internal, 50001=Database, 50002=IO
- Handler 返回 `AppResult<T>`，由 `IntoResponse` 自动转换

### Database

SQLite (WAL mode)。30 个 migration 文件在 `server/migrations/`（启动自动运行）。核心表：users, novels, chapters（含 translated_title）, chapter_sections, reading_progress, translation_results, translation_jobs, translation_glossary, sessions, audit_logs, folders。ORM 层使用 Sea-ORM，迁移层使用 sqlx。

### Translation Job 状态机

```
queued → running → done
                 → retrying → (Worker 重新 claim，回到 running)
                 → failed (retry_count >= max_retries)
```

- `retrying` 状态的 job 会被 Worker 的 `claim_next()` 重新拾取
- 重试判定基于 `failed_ids` 集合：attempt 结束后收集失败目标 ID，非空且 `retry_count < max_retries` 则原地替换 `workset_json` 为失败子集并标记 `retrying`

**任务类型（job_kind）：**
- `prefetch_chapters`：`workset_json` 存储 chapter_id 列表，Worker 按章节展开翻译
- `retranslate_sections`：`workset_json` 存储 section_id 列表，Worker 直接翻译指定 section

**进度追踪：** `attempt_done`/`attempt_total`（整型，每轮 attempt 从 0 开始），对外进度比例由 API 层计算。

**Retry 收敛：** attempt 结束后 `workset_json` 原地替换为失败子集，`attempt_total` 收缩，避免重试时重跑已成功目标。

### Translation Dispatch（翻译调度触发点）

翻译不直接调用 LLM，而是写入 `translation_jobs` 表后由后台 Worker 消费。触发入队的场景：

| 用户操作 | 接口 | 触发方式 |
|---------|------|---------|
| 上传小说 | `POST /novels/upload` | 自动入队第一章 + 异步语言检测 |
| 手动预取 | `POST /translation/prefetch` | 入队指定范围 |
| 阅读进度上报 | `PUT /novels/{id}/progress` | 自动入队后续 `prefetch_window_size` 章 |
| 手动重译 | `POST /translation/retranslate` | 失效缓存后入队 |
| 语言检测 | `POST /novels/{id}/detect-language` | **唯一直接同步调 LLM**（不经 Worker） |

Worker 每 2s 轮询 `queued/retrying` 状态的 job，解析 `workset_json`，按 `job_kind` 分支执行：`prefetch_chapters` 按章节展开 section 粒度并发翻译，`retranslate_sections` 直接翻译目标 section。attempt 结束后收集失败 ID，`workset_json` 原地替换为失败子集实现 retry 收敛。翻译结果写入双层缓存（L1 moka + L2 SQLite）。

### SSE 实时推送

后端 `EventBus`（`tokio::sync::broadcast`, capacity=256）在 Worker 翻译完成 section/title、job 结束时发布事件。SSE 端点 `GET /api/v1/translation/events?novel_id=X` 按 novel_id 过滤推送给前端，需 cookie session 鉴权 + 归属校验。前端 `translation.ts` store 用 `EventSource` 监听，section_completed 刷新单个 section 状态，title_completed 刷新 TOC，job_completed/stream_reset 触发全量刷新。`refreshStatus` 保留 `translating` 状态不被覆盖（API 只返回 ready/none）。

### 章节标题翻译

`chapters.translated_title` 字段由 Worker 在 sections 翻译完成后调用 `TranslationService::translate_title()` 填充。API（get_toc、get_chapter、get_chapter_translation）返回此字段。前端翻译模式开启时，TOC 和章节标题优先显示翻译标题。

### Frontend (`web/src/`)

```
api/             → axios HTTP 客户端分模块 (auth, novels, reader, translation)
pages/           → LibraryPage, ReaderPage, LoginPage, RegisterPage, SettingsPage
components/      → BookCard, FileUploader, NavBar, ProgressBar, SectionRenderer,
                   SelectionTooltip, StaleBanner, TocSidebar
stores/          → Pinia stores: auth, library, reader, settings, translation (SSE EventSource)
router/          → Vue Router (history mode)
styles/          → Tailwind CSS + CSS variables
```

构建产物输出到 `web/dist/`，后端直接 serve 并做 SPA fallback（Vue Router history mode）。

### LLM Translation

配置在 TOML 的 `[llm]` 和 `[providers.*]` 段。支持多个 provider，通过 `llm.active_provider` 切换。每个 provider 可配置多个 model 及其覆盖参数。翻译流程：splitter 分段 → service 编排 → provider 调用 → cache 缓存 → worker 后台预取。

### Deploy

Docker 三阶段构建：Rust 编译 → Node 前端构建 → Debian slim 运行时。`entrypoint.sh` 支持通过 `BOOTSTRAP_DEFAULT_EMAIL/PASSWORD` 自动创建首个用户。数据持久化通过 `runtime-data/` 卷挂载到 `/app/data`。
