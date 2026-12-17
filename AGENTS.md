# AGENTS.md

本文件给任何 AI agent 提供本仓库的工作指南（Claude Code / Codex / Cursor / Gemini CLI 等都直接读 AGENTS.md）。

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
cd server && cargo run -- admin user create --email <email> --password <password> [--admin]   # --admin 建管理员

# Frontend
cd web && npm ci && npm run dev             # 开发 (默认 5173 端口)
cd web && npm test                          # vitest 单元测试
cd web && npm run build                     # vue-tsc + vite 构建到 web/dist/

# Deploy (Container)
docker/build-local.sh                      # 本地构建三阶段镜像 (Rust → Node → Debian)，清华源；直接 podman build . 则用官方源。正式镜像由 GitHub Actions 构建并推到 GHCR
```

## Architecture

### Config: TOML, not .env

**后端运行时配置从 `server/backend-config.toml` 读取**（TOML 格式），不再使用 `.env`。仓库里没有 `.env`：容器环境变量只有 VPS 单元文件读的 `deploy/podman/elab-app.env`（bootstrap 管理员账户）。搜索顺序：`BACKEND_CONFIG_PATH` 环境变量 → `./backend-config.toml` → `./server/backend-config.toml`。**配置里的相对路径（数据库、上传目录、封面目录）相对于进程 cwd**，所以本地要在 `server/` 下启动，`./runtime-data/` 才会落在 `server/runtime-data/`（容器内 cwd 是 `/app`，对应挂载的 `/app/runtime-data`）。

### Logging: 本地时区

`main()` 是同步函数，tracing 在 tokio runtime 创建前初始化（`ChronoLocal` 时间格式化需要单线程环境获取本地 UTC 偏移量）。日志时间戳显示为本地时间。日志是 JSONL，分析用 `.agents/skills/jsonl-log-analysis/`（`SKILL.md` + jq 脚本，流式过滤，不整读大文件）：任何 agent 直接读 SKILL.md 照做。

### Backend (`server/crates/`，Cargo workspace)

```
app/src/
  main.rs        → 同步入口：tracing 初始化(ChronoLocal) → tokio runtime → admin CLI / web server 分支；
                   启动时 recover_incomplete_jobs（把滞留 running 的 job 重置 queued）+ spawn worker 池
  app.rs         → 装配 AppState、build_router 并启动 HTTP 服务；cwd 下存在 web/dist/ 时同时 serve SPA，否则 API-only
  admin.rs       → admin CLI（`admin user create ... [--admin]`：邮箱去空格+小写，建号即视为已验证）
api/src/
  router.rs      → build_api_routes(): /api/v1（含 /health）+ /api-docs(Scalar OpenAPI UI) + /api-docs/openapi.json
  state.rs       → AppState: db + Arc<Config> + Arc<ProviderResolver> + CancellationToken + Arc<JobQueue> + CancelRegistry
  openapi.rs     → utoipa ApiDoc：聚合各 handler 的 #[utoipa::path]，tag 中文化，挂载 Scalar UI
  middleware/    → trace.rs(trace_id) + rate_limit.rs（MVP 透传，未实际限流）
  auth/          → 注册（邮箱验证码）/登录/登出/session cookie/public config (Argon2)；middleware::AuthUser extractor + AdminUser（要求 is_admin，否则 403 admin_only）；session 响应带 is_admin
  novel/         → EPUB 上传解析入库、列表/详情/删除/下载/封面、文件夹
  reader/        → toc、章节、阅读进度；都按 `?pipeline=` 读 chapter_translations，缺省取 primary_pipeline（已译章最多的流水线）；render.rs 把 chapters.source_doc_json 的块与译文的 span 合成结构保持文档 `doc`（逐块原文 / 译文，插画与分隔原位），插画 / 版权页等非 story 章节没有 chapter_translations 行、`chapter_kind` 随章节下发
  task_man/      → 任务 start(含 mode)/page/detail/cancel/delete；只负责 job 记录 + 入队
  pipeline/      → GET /pipelines（注册流水线 + actions + glossary 能力 + 槽位 + 是否已装载）；
                   GET/PUT/DELETE /novels/{id}/pipelines/{name}/glossary[/{term_id}]（经 GlossaryEditor，不支持的 404、只读的 400）
  llm/           → 设置页：用户 LLM provider CRUD / 测连接 / 流水线装载（/api/v1/llm/*）
  admin/         → 账户管理（管理员）：GET/POST /admin/users、POST /admin/users/{id}/password（重置密码并删掉该账户全部会话）；写 audit_logs
common/src/
  config.rs      → Config（TOML 反序列化）+ ProviderKind + LlmApiTypes（`[llm.api_types]` 接口类型开关）；[llm.active_provider]/[providers.*] 现在只给 bench 用；已无 active_pipeline
  db/mod.rs      → SQLite (WAL) + sqlx::migrate! 自动迁移
  entities/      → Sea-ORM 实体（含 chapter_translations / user_llm_providers / user_pipeline_bindings）
  user_llm.rs    → provider 行 → LlmProviderConfig；model_options；mask_secret（key 打码）
  pipeline_state.rs → pipeline_states 表的通用读写
  parser/ doc_ir/ splitter.rs → EPUB 解析、文档 IR、分段
  constants/ error.rs audit.rs storage.rs utils/
translate/src/   → 纯翻译业务库（无 handler）
  contract.rs    → chapter_translations 的唯一读写口（persist_chapter_translation 按 (chapter, pipeline) upsert、load_chapter_translation、
                   primary_pipeline、clear_chapter_translations、report_job_progress / report_job_stage）
  pipeline.rs    → TranslationPipeline trait（name/description/llm_slots/run/resume + actions()/run_action()/glossary() + clear_translation_state）
                   + LlmSlot/LlmSlots/PipelineRunContext + PipelineAction{key,label,description} + JobMode（Translate | Retranslate | Action(key)）
                   + GlossaryEditor trait + PipelineRegistry（default_registry() 逐个 register，新流水线加一行即可）
  pipelines/     → bootstrap_qa（现行精翻流水线：bootstrap 预分析 → orchestrator 编排；动作 `bootstrap` 预分析、术语表只读、
                   产物存 pipeline_states novel 域 key `bootstrap`；params.rs 定义自己的分段长度参数）、
                   jsonl_window（中间态存 pipeline_states：章节域 `items`、novel 域 `glossary` / `glossary_user`；动作 `glossary` 提取术语、术语表可编辑）
  worker.rs      → JobQueue (tokio::mpsc 多消费者) + CancelRegistry + run_job（claim 并清空 stage → 按 pipeline_name 取流水线 → 按 mode 分派）+ recover_incomplete_jobs
  provider_resolver.rs → 按用户装载把 provider 行拼成 LlmSlots；按 (provider_id, updated_at, model) 缓存 LlmClient
  llm_client.rs providers/(openai_chat, openai_responses) rate_limiter.rs
bench/src/       → 评测引擎（align/case/judge/metrics/report），provider 来自 TOML，结果写独立 bench.db
```

### API Convention

- 所有 API 在 `/api/v1/` 下，`/api/v1/health` 为健康检查
- 接口文档：`/api-docs`（Scalar UI）+ `/api-docs/openapi.json`（原始 spec）
- 主要路由分组：
  - `/api/v1/auth/*` — 认证（注册/登录/登出/session/公开配置）
  - `/api/v1/novels/*` — 小说管理（上传/列表/详情/删除/下载/封面/文件夹）+ `/novels/{id}/toc?pipeline=` + `/novels/{id}/progress`；详情带 `translations[]`（各流水线的 chapter_total / chapter_translated / chapter_pending）
  - `/api/v1/translation/chapter/{chapter_id}?pipeline=` — 章节（reader 模块，按 (chapter, pipeline) 读 chapter_translations）：`doc` 逐块原文 / 译文（所有章节都有，没译文时前端显示原文），插画走 `/novels/{id}/assets/{asset}`；整章纯文本 `translation_text` 只给旧客户端
  - `/api/v1/novels/{id}/pipelines/{name}/glossary`（GET / PUT）、`.../glossary/{term_id}`（DELETE）— 流水线术语表；不支持 → 404 `glossary_not_supported`，只读（bootstrap_qa）→ 400 `glossary_read_only`
  - `/api/v1/tasks/*` — 任务管理（task_man：start 带 `pipeline_name`/`mode`、page、detail、cancel、delete）
  - `/api/v1/pipelines` — 注册流水线清单（name/description/actions[]/capabilities{glossary, glossary_editable}/slots/configured）
  - `/api/v1/llm/providers[/{id}[/test]]`、`/api/v1/llm/bindings[/{pipeline_name}]`、`/api/v1/llm/api-types` — 设置页 LLM provider、流水线装载、接口类型开关
  - `/api/v1/admin/users`（GET 列表 / POST 新建）、`/api/v1/admin/users/{id}/password`（POST 重置密码）— 账户管理，需管理员
  - `/api/v1/folders/*` — 文件夹
- 响应格式：`{ "code": 0, "message": "ok", "data": T }`（成功）或 `{ "code": 40000, "message": "...", "data": null }`（失败）
- 错误码：40000=BadRequest, 40100=Unauthorized, 40300=Forbidden, 40400=NotFound, 40900=Conflict, 50000=Internal(anyhow), 50001=Database(DbErr)
- Handler 返回 `AppResult<T>`，由 `IntoResponse` 自动转换
- 鉴权：cookie session（`AuthUser` extractor），所有非公开接口按 `user_id` 过滤数据；管理接口用 `AdminUser`（要求 `users.is_admin`，否则 403 `admin_only`）

### Database

SQLite (WAL mode)。**16 个 migration 文件**在 `server/migrations/`（启动自动运行），最新为 `20261217000001_users_is_admin.sql`（`users` 加 `is_admin`；前一个 `20261216000003_per_pipeline_translations.sql` 把译文改按 (chapter_id, pipeline_name) 存进 `chapter_translations`、job 加 `stage`、删 `glossary_entries`，不回填旧译文）。核心表：`users`(含 is_admin), `novels, chapters`(只有原文), `folders, series, reading_progress, audit_logs, translation_jobs`(含 pipeline_name / mode / status / stage / 通用进度), `chapter_translations`(每条流水线一份整章译文，阅读器与 bench 唯一必读), `chapter_sections, pipeline_states`(各流水线私有中间态与资产), `user_llm_providers, user_pipeline_bindings`(用户 LLM 配置与装载)。完整 DDL、分层说明与各模块读写契约矩阵见 `docs/database-design.md`。ORM 层使用 Sea-ORM，迁移层使用 sqlx。外键已全部移除（业务层手动级联）。

### 任务管理与翻译执行解耦

`task_man` 模块只管 **job 记录的 CRUD + 入队**，`translate/worker` 负责 **执行**，两者通过 `AppState` 共享的 `JobQueue`（tokio::mpsc）解耦：

- `POST /api/v1/tasks`（task_man::start）：参数 `pipeline_name`（**必填**，必须是已注册名；缺失 / 空串 / 未注册 → 400。历史 job 行里名称为空时读写都按 `DEFAULT_PIPELINE_NAME` = `bootstrap_qa` 退默认）+ `mode`（缺省 `translate`：只译待翻译章节 / `retranslate`：清掉**本流水线**的译文与进度后整本重译 / 其他值必须是该流水线 `GET /pipelines` 里 `actions[]` 的 key（今天只有 `bootstrap` = bootstrap_qa 预分析、`glossary` = jsonl_window 提取术语），否则 400 `unknown_mode: <raw>`）。handler 先校验：流水线已注册、该用户该流水线的 LLM 槽位已全部装载（未装载 → 400，文案面向用户），同一本书上已有活动任务且模式兼容（`translate` 可搭 `retranslate` 的便车，其余必须完全相同）则直接复用，否则 400 `novel_busy`（一本书同时只有一个活动任务）；通过后建 job 记录(queued) → `state.job_queue.enqueue(job_id)` → 立即返回。handler **完全不知道 worker 如何执行**。
- `POST /api/v1/tasks/{id}/cancel`（task_man::cancel）：从 `state.cancel_registry` 取出该 job 的 CancellationToken 并 `cancel()`。令牌会一路传进 `LlmClient::complete`（`LlmRequest.cancel`）：进行中的 LLM 请求立即丢弃、网络重试与退避立即停止（返回 `LlmProviderError::Cancelled`，不算失败），流水线在下一个 checkpoint 按取消收尾并保存账本。
- 上传小说（`novel::upload_novel`）**只解析入库，不自动入队翻译**——翻译必须由用户手动 `POST /tasks` 触发。

### Job 状态机

```
queued → running → done
                 → failed   (panic 或翻译错误；catch_unwind 兜底)
                 → cancelled (用户取消；已 cancelled 的不会被覆盖成 FAILED/DONE)
```

- **atomic claim**：worker `UPDATE translation_jobs SET status='running' WHERE id=? AND status='queued'`，`rows_affected==0` 表示已被其他 worker 抢占或状态已变，直接退出。**无 retrying 状态、无 retry 收敛逻辑**。
- **stage**：`status` 是通用状态机，不含阶段信息。流水线通过 `contract::report_job_stage` 自报自由文本阶段（常量 `premium_job_stage`：`bootstrap` / `glossary` / `translating`），worker 领取任务时清空；`GET /tasks/{id}` 与列表项都带 `stage`，前端显示「预分析中 / 提取术语中 / 翻译中」。
- **recover_incomplete_jobs**：服务重启时把滞留的 `running` job 重置为 `queued` 再入队，由新 worker 池消费（避免崩溃后 job 永远卡 running）。
- **按 mode 分派**（`worker::run_claimed_job`）：`retranslate` → `clear_for_retranslation` 后 `run`；`translate` → `clear_incomplete_other_pipelines` 后 `run`；动作键 → `run_action(ctx, key)`。
- **译文按流水线隔离**：整章最终译文写 `chapter_translations`（`contract::persist_chapter_translation` 按 (chapter, pipeline) upsert），阅读器 / bench 按 (chapter, pipeline) 读。「资产」= `pipeline_states` novel 域（bootstrap_qa 的 `bootstrap` 产物、jsonl_window 的 `glossary` / `glossary_user`），重译与切流水线都保留；「进度」= 章节域 `pipeline_states` + `chapter_sections`，由各流水线的 `clear_translation_state` 清。
  - `retranslate` 只清本流水线自己的译文与进度。
  - 用流水线 B 开始 `translate` 时，同一本书上**其他没译完**的流水线 A 的译文行与进度会被清掉（已译完的不动），B 续跑自己的进度。
- **流水线 resume**：worker 拿到 job 后按 `pipeline_name` 从 `PipelineRegistry` 取流水线，`translate` / `retranslate` 走 `run`（内部按已有进度决定首次预分析还是续跑），动作键走 `run_action`。新流水线只要把整章最终译文写回 `chapter_translations` 即可被阅读器与评测读取，中间态存 `pipeline_states`。

### LLM 配置：用户级 provider + 流水线装载（存 DB），TOML 只给 bench

- Web 服务里 provider 属于**用户**：表 `user_llm_providers`，由设置页通过 `/api/v1/llm/providers` CRUD 维护，`POST /llm/providers/{id}/test` 测连接。字段与 TOML `[providers.*]` 对齐（kind / base_url / api_key / chat_path / headers_json / timeout_seconds / stream / default_model / models_json / rate_limit_per_min / max_concurrency）。**provider 不再有分段长度字段**：一次调用塞多少文本是流水线策略，由各流水线自己的参数决定（`bootstrap_qa` → `BootstrapQaParams`，来自任务的 `PipelineRunOptions::params`，默认预分析 20000 / 翻译 10000，未知键报错；`temperature` 也在这里，默认 0.3，由流水线叠加到每次请求上；provider 的 `extra_params` 里写 `"temperature": null` 可钉住不发，用于不接受该参数的模型）。`api_key` 当前**明文入库**（见 `docs/database-design.md` 4.12），接口返回一律经 `mask_secret` 打码。
- provider 接口类型开关在 TOML `[llm.api_types]`（`openai_chat` / `openai_responses` / `anthropic`，默认 true / false / false）。`GET /api/v1/llm/api-types` 给设置页渲染类型下拉；关闭的类型：新建 / 改类型 → 400，装载到流水线 → 400，测连接 / 开任务给明确错误；存量行保留但接口返回 `enabled: false`。开关只是准入，**不代表已实现**：目前只有 `openai_chat` 有实现，其余类型打开后调用会得到「未实现」错误。
- 流水线只声明自己需要哪些 LLM 槽位（`TranslationPipeline::llm_slots() -> Vec<LlmSlot{key,label,description}>`，`LlmSlot::TRANSLATE` 是通用正文翻译槽）；「某用户给某流水线每个槽位绑哪个 provider / model」存 `user_pipeline_bindings`（`GET /llm/bindings`，`PUT /llm/bindings/{pipeline_name}`；`model` 为空用 provider 的 `default_model`）。
- 任务开始时 `ProviderResolver::resolve` 把两者拼成 `LlmSlots`（槽位 → `Arc<LlmClient>`），并按 (provider_id, updated_at, model) 缓存客户端，同一 provider 的限流器跨任务复用；改 key / base_url 后 `updated_at` 变化自然失效。任一槽位未装载、provider 已删或配置非法 → 任务不能开始（接口侧 400）。bench 与测试用 `ProviderResolver::fixed(client)`（所有槽位同一客户端，不查库）。
- `GET /api/v1/pipelines` 返回注册流水线（name / description / actions[] / capabilities{glossary, glossary_editable} / slots / configured），前端据此渲染装载表单与「未装载」提示；响应里的 `active` 固定为默认流水线名 `bootstrap_qa`（配置里已没有 active_pipeline，任务必须显式指定 `pipeline_name`）。

> **注**：fast（边看边翻）模式与 SSE 实时推送（EventBus + `/translation/events`）已在 `feat/premium-only` 分支移除。章节标题**不再单独发请求翻译**：`translated_title` 按 (chapter, pipeline) 存在 `chapter_translations`，由 `contract::persist_chapter_translation` 从译文推导——流水线输出带标题就清洗后用，没带时若原文首块是 1/2 级标题且首个 span 的首行非空，就取它当标题；upsert 时只在本次有标题才覆盖，`None` 保留旧值。进度通过 `GET /api/v1/tasks/{id}`（task_man::detail，读 `progress_total / progress_done`）轮询。

### Frontend (`web/src/`)

```
api/             → axios HTTP 客户端分模块 (auth, novels, reader, tasks, pipelines, llm)
pages/           → LibraryPage, ReaderPage, LoginPage, RegisterPage, SettingsPage
components/      → BookCard, FileUploader, ProgressBar, TocSidebar, GlossaryModal, TasksPanel, ChapterNav,
                   ReaderContent（原文 / 译文切换）, ReaderSettings（Aa：字号 / 行高 / 页宽）, ChapterDoc（按块类型渲染 doc）, MicroText（微标记 → VNode）
stores/          → Pinia stores: auth, library, reader, tasks, pipelines, llm, toast
stores/readerSettings.ts → 阅读设置（字号 14–26 / 行高 1.5–2.5 / 页宽 窄中宽），localStorage `reader-settings`，应用为 CSS 变量 `--reader-font-size` / `--reader-line-height` / `--reader-max-width`（App 启动时 `useReaderSettings()` 读一次）
composables/       → useTaskDisplay（任务阶段 / 进度文案）、useIsMobile（`matchMedia('(max-width: 768px)')` 单例）
router/          → Vue Router (history mode)
styles/          → Tailwind CSS + CSS variables
```

阅读与任务都按流水线：BookCard 的动作按钮来自 `GET /pipelines` 的 `actions[]`（预分析 / 提取术语），「重译」只对所选流水线且已有译文时出现，「术语表」只在 `capabilities.glossary` 为真时出现；GlossaryModal 单一列表，`glossary_editable` 时可增删；ReaderPage 在有多个可读流水线时显示流水线下拉（`reader.switchPipeline`）；任务阶段文案由 `stage` 驱动（`composables/useTaskDisplay.ts`）。阅读器用章节接口的 `doc` 按块渲染（标题 / 段落 / 分隔 / 插画 / 脚注）：有译文默认显示译文，「看原文」纯前端切换（两种文本同一次响应到达）；未译章节显示原文并保留「看下一章已译」入口，插画章直接可读，所以每本书的「阅读」按钮永远在（没译文时是次要样式，点封面同样进阅读器）；微标记（em / strong / ruby / sup）由 `utils/microMarkup.ts` 转成 VNode，不用 v-html。

移动端（单一断点 `@media (max-width: 768px)`，各组件 scoped CSS + `main.css` 的表单 / 弹窗通用规则）：书架的系列侧栏和阅读器的目录都变成抽屉（`open` prop + `close` emit + 遮罩，关着时 `inert`），顶栏多了「☰ 系列」/「‹ 书架」+「☰ 目录」入口；章节导航钉在底部；设置页 / 登录页单列。阅读设置（Aa）桌面是按钮下方的弹出层，手机是底部弹层（带「完成」）。

构建产物输出到 `web/dist/`，后端直接 serve 并做 SPA fallback（Vue Router history mode）。

> 设置页 `/settings`：provider 卡片（增删改 + 测试连接）与每条流水线的装载表单（每个槽位选 provider + model）。`pipelines` store 的 `isConfigured(name)` 驱动 BookCard 的「未装载 LLM，去设置」提示与按钮禁用；旧后端（没有 `/llm`、`/pipelines` 的 `configured` 字段）时 store 回退为空列表 / 视为已配置。管理员另看到「账户管理」（建账户 / 重置密码，`/api/v1/admin/users`；重置自己的密码后当前会话被登出）。

### Deploy

Docker 三阶段构建：Rust 编译 → Node 前端构建 → Debian slim 运行时。镜像由 GitHub Actions（`.github/workflows/image.yaml`）构建并推到 GHCR（`ghcr.io/<owner>/<repo>/app`：`v*` tag → 版本号 + `latest`；推 master 但只有改了 Dockerfile / .dockerignore / docker/ 时 → `sha-<短哈希>`，改 server/ web/ 代码不触发；Actions 页面手动触发 → `sha-<短哈希>`）。VPS 以普通用户用 rootless Podman 运行容器（`deploy/podman/elab-app.service`，只监听 127.0.0.1:8080），宿主机 nginx + certbot 终止 HTTPS（`deploy/nginx/elab.conf`），`deploy/podman/update.sh` 负责拉取 / 备份 / 重启；开发机有 Podman 时也可以本地构建后 `podman save` 导出直接部署，不经过 GitHub（见 `docs/deploy.md` 附录）。`entrypoint.sh` 支持通过 `BOOTSTRAP_DEFAULT_EMAIL/PASSWORD` 自动创建首个**管理员**账户（`admin user create --admin`），之后在网页里建其他账户；步骤见 `docs/deploy.md`。数据持久化通过 `runtime-data/` 卷挂载到 `/app/runtime-data`（配置里的 `./runtime-data/` 路径相对进程 cwd：本地是 `server/`，容器内是 `/app`，VPS 上是 `/opt/novel/app/runtime-data`）。
