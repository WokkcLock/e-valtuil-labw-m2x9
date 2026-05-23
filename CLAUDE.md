# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

在线小说阅读网站，后端 Rust (Axum) + 前端 Vue 3 (TypeScript + Vite + Tailwind CSS)。支持 EPUB/PDF 上传解析、AI 翻译（OpenAI API）、跨设备阅读进度同步。

## Commands

```bash
# Backend
cd server && cargo build              # 构建
cd server && cargo run                 # 启动服务 (需要 .env)
cd server && cargo test                # 运行所有测试
cd server && cargo test auth_test      # 运行单个测试文件
cd server && cargo test test_name      # 运行单个测试函数

# Admin CLI
cd server && cargo run -- admin user create --email <email> --password <password>

# Frontend
cd web && npm ci && npm run dev        # 开发
cd web && npm run build                # 构建生产版本

# Database migrations (auto-run on startup via sqlx::migrate!)
# Migrations are in server/migrations/

# Deploy (Container)
docker compose build                    # 构建镜像
docker compose up -d                    # 后台启动
docker compose logs -f app              # 查看日志
```

## Architecture

Workspace 根目录包含 `server/`（Rust 后端）和 `web/`（Vue 前端）。

### Backend (`server/src/`)

```
main.rs          → 入口：服务器启动 或 admin CLI 分支
app.rs           → Axum Router 组装，SPA fallback，CORS
config.rs        → 全部从环境变量读取的 Config struct
state.rs         → AppState: SqlitePool + Config + TranslationCache
error.rs         → AppError enum + ApiResponse<T> 统一响应
db/mod.rs        → SQLite 连接池 (WAL mode, FK enabled) + 自动 migrate
modules/
  auth/          → 注册/登录/session/邮箱验证 (middleware 提取当前用户)
  novel/         → 文件上传、解析、封面提取
    parser/      → epub_parser, pdf_parser (按 format 分发)
  reader/        → 阅读进度 CRUD、章节内容获取
  translation/   → AI 翻译核心
    providers/   → TranslateProvider trait + openai_chat/openai_responses 实现
    service.rs   → 翻译编排、重试、glossary 上下文注入
    cache.rs     → L1 moka 内存缓存
```

### API Pattern

- 所有 API 挂在 `/api/v1/` 下
- 响应格式统一：`{ code: 0, message: "ok", data: T }`
- 错误码：40000=BadRequest, 40100=Unauthorized, 40400=NotFound, 40900=Conflict, 500xx=Internal
- Handler 返回 `AppResult<T>`，由 `IntoResponse` 自动转换

### Frontend (`web/`)

Vue 3 + TypeScript + Vite + Tailwind CSS + Pinia + Vue Router。构建产物输出到 `web/dist/`，后端直接 serve 并做 SPA fallback。

### Database

SQLite (WAL mode)，11 个 migration 文件在 `server/migrations/`。核心表：users, novels, chapters_or_pages, reading_progress, translation_segments, translation_jobs, sessions, audit_logs。

### Config

全部配置通过环境变量（`.env` 文件），见 `.env.example`。`SESSION_SECRET` 是唯一必填项。
