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

### Backend (`server/src/`)

```
main.rs          → 入口：web server 或 admin CLI 分支；启动时 spawn 翻译 worker
app.rs           → build_router(): /api/v1 路由 + SPA fallback + CORS + rate limit middleware
config.rs        → Config struct (48 项参数)，从 TOML 反序列化，含多 LLM provider 配置
state.rs         → AppState: Db + Arc<Config> + TranslationCache + RateLimiter + CancellationToken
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
    service.rs   → 翻译编排、重试、glossary 上下文注入
    cache.rs     → L1 moka 内存缓存 + 数据库持久化
    jobs.rs      → 后台翻译 worker (tokio::spawn)
    splitter.rs  → 文本分段逻辑
    rate_limiter.rs → LLM 调用专用限流 (信号量 + 令牌桶)
```

### API Convention

- 所有 API 在 `/api/v1/` 下，`/api/v1/health` 为健康检查
- 响应格式：`{ "code": 0, "message": "ok", "data": T }`（成功）或 `{ "code": 40000, "message": "...", "data": null }`（失败）
- 错误码：40000=BadRequest, 40100=Unauthorized, 40300=Forbidden, 40400=NotFound, 40900=Conflict, 50000=Internal, 50001=Database, 50002=IO
- Handler 返回 `AppResult<T>`，由 `IntoResponse` 自动转换

### Database

SQLite (WAL mode)。18 个 migration 文件在 `server/migrations/`（启动自动运行）。核心表：users, novels, chapters_or_pages, sections, reading_progress, translation_segments, translation_jobs, translation_glossary, sessions, audit_logs, folders。ORM 层使用 Sea-ORM，迁移层使用 sqlx。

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

### LLM Translation

配置在 TOML 的 `[llm]` 和 `[providers.*]` 段。支持多个 provider，通过 `llm.active_provider` 切换。每个 provider 可配置多个 model 及其覆盖参数。翻译流程：splitter 分段 → service 编排 → provider 调用 → cache 缓存 → worker 后台预取。

### Deploy

Docker 三阶段构建：Rust 编译 → Node 前端构建 → Debian slim 运行时。`entrypoint.sh` 支持通过 `BOOTSTRAP_DEFAULT_EMAIL/PASSWORD` 自动创建首个用户。数据持久化通过 `runtime-data/` 卷挂载到 `/app/data`。
