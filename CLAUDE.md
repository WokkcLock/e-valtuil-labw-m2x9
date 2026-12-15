# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

在线小说阅读网站。后端 Rust (Axum 0.8 + Sea-ORM + SQLite) + 前端 Vue 3 (TypeScript + Vite 8 + Tailwind CSS 4)。支持 EPUB 上传解析、AI 精翻（多 LLM provider）、跨设备阅读进度同步。单进程同时 serve API 和前端 SPA。

## Commands

```bash
# Backend（Cargo workspace：server/crates/{common,translate,api,app,bench}；命令都在 server/ 下执行）
cd server && cargo build                    # 构建（默认成员只有 app；全量用 --workspace）
cd server && cargo run --offline            # 启动服务（读 backend-config.toml；server/.cargo/config.toml 定义了别名 `cargo start`）
cd server && cargo test --workspace         # 运行全部测试（common / api contract / translate / bench）
cd server && cargo test -p translate <name> # 运行单个测试函数（裸 `cargo test` 只跑 app）
BACKEND_CONFIG_PATH=/path/to/config.toml cargo run  # 指定配置文件

# Admin CLI
cd server && cargo run -- admin user create --email <email> --password <password>

# Frontend
cd web && npm ci && npm run dev             # 开发 (默认 5173 端口)
cd web && npm test                          # vitest 单元测试
cd web && npm run build                     # vue-tsc + vite 构建到 web/dist/

# Deploy (Container)
docker compose build                        # 三阶段构建 (Rust → Node → Debian)
docker compose up -d                        # 后台启动
docker compose logs -f app                  # 查看日志
```

## Architecture

### Config: TOML, not .env

**后端运行时配置从 `server/backend-config.toml` 读取**（TOML 格式），不再使用 `.env`。`.env` 仅用于 docker compose 编排变量（端口、UID、镜像源、bootstrap 用户）。搜索顺序：`BACKEND_CONFIG_PATH` 环境变量 → `./backend-config.toml` → `./server/backend-config.toml`。**配置里的相对路径（数据库、上传目录、封面目录）相对于进程 cwd**，所以本地要在 `server/` 下启动，`./runtime-data/` 才会落在 `server/runtime-data/`（容器内 cwd 是 `/app`，对应挂载的 `/app/runtime-data`）。

### Logging: 本地时区

`main()` 是同步函数，tracing 在 tokio runtime 创建前初始化（`ChronoLocal` 时间格式化需要单线程环境获取本地 UTC 偏移量）。日志时间戳显示为本地时间。

### Backend (`server/crates/`，Cargo workspace)

```
app/src/
  main.rs        → 同步入口：tracing 初始化(ChronoLocal) → tokio runtime → admin CLI / web server 分支；
                   启动时 recover_incomplete_jobs（把滞留 running 的 job 重置 queued）+ spawn worker 池
  app.rs         → 装配 AppState、build_router 并启动 HTTP 服务；cwd 下存在 web/dist/ 时同时 serve SPA，否则 API-only
  admin.rs       → admin CLI（`admin user create ...`：邮箱去空格+小写，建号即视为已验证）
api/src/
  router.rs      → build_api_routes(): /api/v1（含 /health）+ /api-docs(Scalar OpenAPI UI) + /api-docs/openapi.json
  state.rs       → AppState: db + Arc<Config> + Arc<ProviderResolver> + CancellationToken + Arc<JobQueue> + CancelRegistry
  openapi.rs     → utoipa ApiDoc：聚合各 handler 的 #[utoipa::path]，tag 中文化，挂载 Scalar UI
  middleware/    → trace.rs(trace_id) + rate_limit.rs（MVP 透传，未实际限流）
  auth/          → 注册（邮箱验证码）/登录/登出/session cookie/public config (Argon2)；middleware::AuthUser extractor
  novel/         → EPUB 上传解析入库、列表/详情/删除/下载/封面、文件夹
  reader/        → toc、章节译文、阅读进度
  task_man/      → 任务 start(含 mode)/page/detail/cancel/delete；只负责 job 记录 + 入队
  pipeline/      → GET /pipelines（注册流水线 + 槽位 + 是否已装载）、glossary
  llm/           → 设置页：用户 LLM provider CRUD / 测连接 / 流水线装载（/api/v1/llm/*）
common/src/
  config.rs      → Config（TOML 反序列化）+ ProviderKind + LlmApiTypes（`[llm.api_types]` 接口类型开关）；[llm.active_provider]/[providers.*] 现在只给 bench 用；已无 active_pipeline
  db/mod.rs      → SQLite (WAL) + sqlx::migrate! 自动迁移
  entities/      → Sea-ORM 实体（含 user_llm_providers / user_pipeline_bindings）
  user_llm.rs    → provider 行 → LlmProviderConfig；model_options；mask_secret（key 打码）
  pipeline_state.rs → pipeline_states 表的通用读写
  parser/ doc_ir/ splitter.rs → EPUB 解析、文档 IR、分段
  constants/ error.rs audit.rs storage.rs utils/
translate/src/   → 纯翻译业务库（无 handler）
  pipeline.rs    → TranslationPipeline trait（name/description/llm_slots/run/resume）+ LlmSlot/LlmSlots/PipelineRunContext
                   + PipelineRegistry（default_registry() 逐个 register，新流水线加一行即可）
  pipelines/     → bootstrap_qa（现行精翻流水线：bootstrap 预分析 → orchestrator 编排；params.rs 定义自己的分段长度参数）、jsonl_window（中间态存 pipeline_states）
  worker.rs      → JobQueue (tokio::mpsc 多消费者) + CancelRegistry + run_job（claim → 按 pipeline_name 取流水线 → resume）+ recover_incomplete_jobs
  provider_resolver.rs → 按用户装载把 provider 行拼成 LlmSlots；按 (provider_id, updated_at, model) 缓存 LlmClient
  llm_client.rs providers/(openai_chat, openai_responses) rate_limiter.rs
bench/src/       → 评测引擎（align/case/judge/metrics/report），provider 来自 TOML，结果写独立 bench.db
```

### API Convention

- 所有 API 在 `/api/v1/` 下，`/api/v1/health` 为健康检查
- 接口文档：`/api-docs`（Scalar UI）+ `/api-docs/openapi.json`（原始 spec）
- 主要路由分组：
  - `/api/v1/auth/*` — 认证（注册/登录/登出/session/公开配置）
  - `/api/v1/novels/*` — 小说管理（上传/列表/详情/删除/下载/封面/文件夹）+ `/novels/{id}/toc` + `/novels/{id}/progress`
  - `/api/v1/translation/chapter/{chapter_id}` — 章节译文（reader 模块，按 chapter_id 取整章拼接译文）
  - `/api/v1/tasks/*` — 任务管理（task_man：start 带 `pipeline_name`/`mode`、page、detail、cancel、delete）
  - `/api/v1/pipelines` — 注册流水线清单（name/description/slots/configured）
  - `/api/v1/llm/providers[/{id}[/test]]`、`/api/v1/llm/bindings[/{pipeline_name}]`、`/api/v1/llm/api-types` — 设置页 LLM provider、流水线装载、接口类型开关
  - `/api/v1/folders/*` — 文件夹
- 响应格式：`{ "code": 0, "message": "ok", "data": T }`（成功）或 `{ "code": 40000, "message": "...", "data": null }`（失败）
- 错误码：40000=BadRequest, 40100=Unauthorized, 40300=Forbidden, 40400=NotFound, 40900=Conflict, 50000=Internal(anyhow), 50001=Database(DbErr)
- Handler 返回 `AppResult<T>`，由 `IntoResponse` 自动转换
- 鉴权：cookie session（`AuthUser` extractor），所有非公开接口按 `user_id` 过滤数据

### Database

SQLite (WAL mode)。**13 个 migration 文件**在 `server/migrations/`（启动自动运行），最新为 `20261216000002_drop_provider_segment_sizes.sql`（provider 表去掉两个分段长度列）。核心表：`users, novels, chapters`(无 translated_title，不翻标题), `folders, series, reading_progress, audit_logs, translation_jobs`(含 pipeline_name / mode / 通用进度), `chapter_sections, glossary_entries, pipeline_states`(各流水线私有中间态), `user_llm_providers, user_pipeline_bindings`(用户 LLM 配置与装载)。完整 DDL、分层说明与各模块读写契约矩阵见 `docs/database-design.md`。ORM 层使用 Sea-ORM，迁移层使用 sqlx。外键已全部移除（业务层手动级联）。

### 任务管理与翻译执行解耦

`task_man` 模块只管 **job 记录的 CRUD + 入队**，`translate/worker` 负责 **执行**，两者通过 `AppState` 共享的 `JobQueue`（tokio::mpsc）解耦：

- `POST /api/v1/tasks`（task_man::start）：参数 `pipeline_name`（**必填**，必须是已注册名；缺失 / 空串 / 未注册 → 400。历史 job 行里名称为空时读写都按 `DEFAULT_PIPELINE_NAME` = `bootstrap_qa` 退默认）+ `mode`（`translate` 只译待翻译章节 / `analyze` 只跑预分析后结束，要求流水线支持 / `retranslate` 清空译文与中间态后整本重译）。handler 先校验：流水线已注册、该用户该流水线的 LLM 槽位已全部装载（未装载 → 400，文案面向用户），同一本书上已有活动任务且模式能覆盖则直接复用；通过后建 job 记录(queued) → `state.job_queue.enqueue(job_id)` → 立即返回。handler **完全不知道 worker 如何执行**。
- `POST /api/v1/tasks/{id}/cancel`（task_man::cancel）：从 `state.cancel_registry` 取出该 job 的 CancellationToken 并 `cancel()`；worker 在 checkpoint 处感知退出。
- 上传小说（`novel::upload_novel`）**只解析入库，不自动入队翻译**——翻译必须由用户手动 `POST /tasks` 触发。

### Job 状态机

```
queued → running → done
                 → failed   (panic 或翻译错误；catch_unwind 兜底)
                 → cancelled (用户取消；已 cancelled 的不会被覆盖成 FAILED/DONE)
```

- **atomic claim**：worker `UPDATE translation_jobs SET status='running' WHERE id=? AND status='queued'`，`rows_affected==0` 表示已被其他 worker 抢占或状态已变，直接退出。**无 retrying 状态、无 retry 收敛逻辑**。
- **recover_incomplete_jobs**：服务重启时把滞留的 `running` job 重置为 `queued` 再入队，由新 worker 池消费（避免崩溃后 job 永远卡 running）。
- **流水线 resume**：worker 拿到 job 后按 `pipeline_name` 从 `PipelineRegistry` 取流水线并调用 `resume`，按当前进度决定走 `bootstrap`（首次预分析）还是直接续跑翻译。`bootstrap_qa` 每章末 `finalize_chapter_status` 把 sections 译文拼接写入 `chapters.translation_text` + 汇总 `translation_status`；新流水线只要把整章最终译文写回 `chapters` 即可被阅读器与评测读取，中间态存 `pipeline_states`。

### LLM 配置：用户级 provider + 流水线装载（存 DB），TOML 只给 bench

- Web 服务里 provider 属于**用户**：表 `user_llm_providers`，由设置页通过 `/api/v1/llm/providers` CRUD 维护，`POST /llm/providers/{id}/test` 测连接。字段与 TOML `[providers.*]` 对齐（kind / base_url / api_key / chat_path / headers_json / timeout_seconds / stream / default_model / default_temperature / models_json / rate_limit_per_min / max_concurrency）。**provider 不再有分段长度字段**：一次调用塞多少文本是流水线策略，由各流水线自己的参数决定（`bootstrap_qa` → `BootstrapQaParams`，来自任务的 `PipelineRunOptions::params`，默认预分析 20000 / 翻译 10000，未知键报错）。`api_key` 当前**明文入库**（见 `docs/database-design.md` 4.12），接口返回一律经 `mask_secret` 打码。
- provider 接口类型开关在 TOML `[llm.api_types]`（`openai_chat` / `openai_responses` / `anthropic`，默认 true / false / false）。`GET /api/v1/llm/api-types` 给设置页渲染类型下拉；关闭的类型：新建 / 改类型 → 400，装载到流水线 → 400，测连接 / 开任务给明确错误；存量行保留但接口返回 `enabled: false`。开关只是准入，**不代表已实现**：目前只有 `openai_chat` 有实现，其余类型打开后调用会得到「未实现」错误。
- 流水线只声明自己需要哪些 LLM 槽位（`TranslationPipeline::llm_slots() -> Vec<LlmSlot{key,label,description}>`，`LlmSlot::TRANSLATE` 是通用正文翻译槽）；「某用户给某流水线每个槽位绑哪个 provider / model」存 `user_pipeline_bindings`（`GET /llm/bindings`，`PUT /llm/bindings/{pipeline_name}`；`model` 为空用 provider 的 `default_model`）。
- 任务开始时 `ProviderResolver::resolve` 把两者拼成 `LlmSlots`（槽位 → `Arc<LlmClient>`），并按 (provider_id, updated_at, model) 缓存客户端，同一 provider 的限流器跨任务复用；改 key / base_url 后 `updated_at` 变化自然失效。任一槽位未装载、provider 已删或配置非法 → 任务不能开始（接口侧 400）。bench 与测试用 `ProviderResolver::fixed(client)`（所有槽位同一客户端，不查库）。
- `GET /api/v1/pipelines` 返回注册流水线（name / description / 支持的模式 / slots / configured），前端据此渲染装载表单与「未装载」提示；响应里的 `active` 固定为默认流水线名 `bootstrap_qa`（配置里已没有 active_pipeline，任务必须显式指定 `pipeline_name`）。

> **注**：fast（边看边翻）模式、SSE 实时推送（EventBus + `/translation/events`）、章节标题翻译（`translated_title`）均已在 `feat/premium-only` 分支移除。进度通过 `GET /api/v1/tasks/{id}`（task_man::detail，读 `progress_total / progress_done`）轮询。

### Frontend (`web/src/`)

```
api/             → axios HTTP 客户端分模块 (auth, novels, reader, tasks, pipelines, llm)
pages/           → LibraryPage, ReaderPage, LoginPage, RegisterPage, SettingsPage
components/      → BookCard, FileUploader, NavBar, ProgressBar, SectionRenderer,
                   SelectionTooltip, StaleBanner, TocSidebar
stores/          → Pinia stores: auth, library, reader, tasks, pipelines, llm, toast
router/          → Vue Router (history mode)
styles/          → Tailwind CSS + CSS variables
```

构建产物输出到 `web/dist/`，后端直接 serve 并做 SPA fallback（Vue Router history mode）。

> 设置页 `/settings`：provider 卡片（增删改 + 测试连接）与每条流水线的装载表单（每个槽位选 provider + model）。`pipelines` store 的 `isConfigured(name)` 驱动 BookCard 的「未装载 LLM，去设置」提示与按钮禁用；旧后端（没有 `/llm`、`/pipelines` 的 `configured` 字段）时 store 回退为空列表 / 视为已配置。

### Deploy

Docker 三阶段构建：Rust 编译 → Node 前端构建 → Debian slim 运行时。`entrypoint.sh` 支持通过 `BOOTSTRAP_DEFAULT_EMAIL/PASSWORD` 自动创建首个用户。数据持久化通过 `server/runtime-data/` 卷挂载到 `/app/runtime-data`（配置里的 `./runtime-data/` 路径相对进程 cwd：本地是 `server/`，容器内是 `/app`）。
