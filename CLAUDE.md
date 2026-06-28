# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

在线小说阅读网站。后端 Rust (Axum 0.8 + Sea-ORM + SQLite) + 前端 Vue 3 (TypeScript + Vite 8 + Tailwind CSS 4)。支持 EPUB 上传解析、AI 精翻（多 LLM provider）、跨设备阅读进度同步。单进程同时 serve API 和前端 SPA。

## Commands

```bash
# Backend
cd server && cargo build                    # 构建
cd server && cargo run                      # 启动服务 (需要 backend-config.toml)
cd server && cargo test                     # 运行所有测试（59 个单元测试，集中在 splitter/worker/premium 等纯逻辑模块，handler 层无测试）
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

`main()` 是同步函数，tracing 在 tokio runtime 创建前初始化（`ChronoLocal` 时间格式化需要单线程环境获取本地 UTC 偏移量）。日志时间戳显示为本地时间。

### Backend (`server/src/`)

```
main.rs          → 同步入口：tracing 初始化(ChronoLocal) → tokio runtime → admin CLI / web server 分支；
                   启动时 recover_incomplete_jobs（把滞留 running 的 job 重置 queued）+ spawn premium worker 池
app.rs           → build_router(): /api/v1 路由 + /api-docs(Scalar OpenAPI UI) + SPA fallback + CORS + trace/rate_limit middleware
config.rs        → Config struct (从 TOML 反序列化)，含多 LLM provider + premium_worker_count 等配置
state.rs         → AppState: db + Arc<Config> + Arc<LlmClient> + CancellationToken + Arc<JobQueue> + CancelRegistry
error.rs         → AppError enum → ApiResponse<T> 统一 JSON 响应 { code, message, data }
db/mod.rs        → SQLite (WAL, FK enabled) + sqlx::migrate! 自动迁移
entities/        → Sea-ORM 实体：users, novels, chapters, chapter_sections, translation_jobs, glossary_entries,
                   reading_progress, sessions, audit_logs, folders, series, email_verification_codes
contants/        → 状态常量：chapter_status / chapter_section_status / premium_job_status / glossary_scope_type / glossary_term_type
middleware/       → trace.rs(trace_id) + rate_limit.rs(classify_path 已实现；中间件当前 MVP 透传，未实际限流)
storage.rs       → 文件存储辅助（上传目录、封面目录）
audit.rs         → 审计日志记录
openapi.rs       → ApiDoc：utoipa 聚合所有 handler 的 #[utoipa::path] 注解 + ToSchema；挂载 Scalar UI；
                   tag 全部中文化（认证 / 小说管理 / 阅读 / 任务管理）
modules/
  auth/          → 注册/登录/session cookie/邮箱验证码 (Argon2 哈希)；handlers/routes/models/middleware(AuthUser)/session
  novel/         → 文件上传(仅 EPUB)、解析、封面、文件夹；handlers/routes/models/parser/(epub+pdf)
  reader/        → 章节目录(toc，含 translation_status + chapter id)、章节译文、阅读进度；handlers/routes/models
  task_man/      → 精翻任务管理 CRUD (start/detail/list/cancel/delete)；handlers/routes/models；/api/v1/tasks/*
  translation/   → 纯翻译业务库（无 handler）：worker + premium + providers + splitter + llm_client + rate_limiter
    worker.rs    → JobQueue (tokio::mpsc 多消费者) + CancelRegistry (per-job CancellationToken) +
                   run_job (atomic claim → premium resume → DONE/FAILED) + recover_incomplete_jobs
    premium/     → 精翻流水线 PremiumPipeline：orchestrator(章节编排 + finalize_chapter_status 拼接整章译文/汇总状态) +
                   bootstrap(预分析) + agents + segment(分段) + context + types
    providers/   → LLM provider 实现 (openai_chat / openai_responses)
    splitter.rs  → 文本分段逻辑
    llm_client.rs→ LLM 客户端封装
    rate_limiter.rs → LLM 调用专用限流 (信号量 + 令牌桶)
```

### API Convention

- 所有 API 在 `/api/v1/` 下，`/api/v1/health` 为健康检查
- 接口文档：`/api-docs`（Scalar UI）+ `/api-docs/openapi.json`（原始 spec）
- 主要路由分组：
  - `/api/v1/auth/*` — 认证（注册/登录/登出/session/公开配置）
  - `/api/v1/novels/*` — 小说管理（上传/列表/详情/删除/下载/封面/文件夹）+ `/novels/{id}/toc` + `/novels/{id}/progress`
  - `/api/v1/translation/chapter/{chapter_id}` — 章节译文（reader 模块，按 chapter_id 取整章拼接译文）
  - `/api/v1/tasks/*` — 任务管理（task_man：建/详情/列表/取消/删除精翻任务）
  - `/api/v1/folders/*` — 文件夹
- 响应格式：`{ "code": 0, "message": "ok", "data": T }`（成功）或 `{ "code": 40000, "message": "...", "data": null }`（失败）
- 错误码：40000=BadRequest, 40100=Unauthorized, 40300=Forbidden, 40400=NotFound, 40900=Conflict, 50000=Internal(anyhow), 50001=Database(DbErr)
- Handler 返回 `AppResult<T>`，由 `IntoResponse` 自动转换
- 鉴权：cookie session（`AuthUser` extractor），所有非公开接口按 `user_id` 过滤数据

### Database

SQLite (WAL mode)。**9 个 migration 文件**在 `server/migrations/`（启动自动运行），最新为 `20260627000001_cleanup_legacy_translation.sql`（清理 fast 翻译遗留：DROP `translated_title` 等）。核心表：`users, novels, chapters`(无 translated_title，premium 不翻标题), `chapter_sections, translation_jobs, glossary_entries, reading_progress, sessions, audit_logs, folders, series, email_verification_codes`。ORM 层使用 Sea-ORM，迁移层使用 sqlx。外键已全部移除（业务层手动级联）。

### 任务管理与翻译执行解耦

`task_man` 模块只管 **job 记录的 CRUD + 入队**，`translation/worker` 负责 **执行**，两者通过 `AppState` 共享的 `JobQueue`（tokio::mpsc）解耦：

- `POST /api/v1/tasks`（task_man::start）：建 job 记录(queued) → `state.job_queue.enqueue(job_id)` → 立即返回。handler **完全不知道 worker 如何执行**。
- `POST /api/v1/tasks/{id}/cancel`（task_man::cancel）：从 `state.cancel_registry` 取出该 job 的 CancellationToken 并 `cancel()`；worker 在 checkpoint 处感知退出。
- 上传小说（`novel::upload_novel`）**只解析入库，不自动入队翻译**——翻译必须由用户手动 `POST /tasks` 触发。

### Premium Job 状态机

```
queued → running → done
                 → failed   (panic 或翻译错误；catch_unwind 兜底)
                 → cancelled (用户取消；已 cancelled 的不会被覆盖成 FAILED/DONE)
```

- **atomic claim**：worker `UPDATE translation_jobs SET status='running' WHERE id=? AND status='queued'`，`rows_affected==0` 表示已被其他 worker 抢占或状态已变，直接退出。**无 retrying 状态、无 retry 收敛逻辑**（不同于已移除的 fast 翻译）。
- **recover_incomplete_jobs**：服务重启时把滞留的 `running` job 重置为 `queued` 再入队，由新 worker 池消费（避免崩溃后 job 永远卡 running）。
- **PremiumPipeline::resume**：worker 拿到 job 后调用，按当前进度决定走 `bootstrap`（首次预分析）还是直接续跑翻译；每章末 `finalize_chapter_status` 把 sections 译文拼接写入 `chapters.translation_text` + 汇总 `translation_status`。

### LLM Translation

配置在 TOML 的 `[llm]` 和 `[providers.*]` 段。支持多个 provider，通过 `llm.active_provider` 切换。每个 provider 可配置多个 model 及其覆盖参数。

精翻流程（`translation/premium/`）：`PremiumPipeline::resume` →（首次）`bootstrap` 预分析 → `segment` 分段 → `orchestrator` 章节编排并发翻译各 section → `finalize_chapter_status` 拼接整章译文 + 汇总状态。section 粒度译文写 `chapter_sections.translation_text` + `translation_status`；章级拼接译文写 `chapters.translation_text`。前端通过 `GET /translation/chapter/{chapter_id}` 读整章译文、`GET /novels/{id}/toc` 的 `translation_status` 判断章节可点性。

> **注**：fast（边看边翻）模式、SSE 实时推送（EventBus + `/translation/events`）、章节标题翻译（`translated_title`）均在 `feat/premium-only` 分支移除。当前只有 premium 精翻，进度通过 `GET /api/v1/tasks/{id}`（task_man::detail）轮询。

### Frontend (`web/src/`)

```
api/             → axios HTTP 客户端分模块 (auth, novels, reader, translation)
pages/           → LibraryPage, ReaderPage, LoginPage, RegisterPage, SettingsPage
components/      → BookCard, FileUploader, NavBar, ProgressBar, SectionRenderer,
                   SelectionTooltip, StaleBanner, TocSidebar
stores/          → Pinia stores: auth, library, reader, settings, translation
router/          → Vue Router (history mode)
styles/          → Tailwind CSS + CSS variables
```

构建产物输出到 `web/dist/`，后端直接 serve 并做 SPA fallback（Vue Router history mode）。

> ⚠️ 前端 `web/src/api/translation.ts` 当前与后端不同步（残留已删除的旧接口如 `/translation/retranslate`、`/translation/sections/status`，且未接入新的 `/api/v1/tasks` 与 `/translation/chapter/{id}`），需另行同步。

### Deploy

Docker 三阶段构建：Rust 编译 → Node 前端构建 → Debian slim 运行时。`entrypoint.sh` 支持通过 `BOOTSTRAP_DEFAULT_EMAIL/PASSWORD` 自动创建首个用户。数据持久化通过 `runtime-data/` 卷挂载到 `/app/data`。
