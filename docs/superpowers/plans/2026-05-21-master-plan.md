# elab-rs 在线小说阅读网站 — 实施计划总览

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement each sub-plan task-by-task.

**Goal:** 构建一个可部署在单台 VPS 的在线小说阅读网站，支持 EPUB/PDF 阅读、AI 翻译、跨端适配。

**Architecture:** 前后端分离开发、单服务部署。Rust (axum) 后端提供 REST API + 静态文件托管 + SPA 路由兜底。Vue 3 前端独立构建，产物嵌入 Rust 二进制。所有状态落盘 SQLite。

**Tech Stack:**
- 后端: Rust + axum + tokio + sqlx(sqlite) + tower-http + tracing + argon2
- 前端: Vue 3 + Vite + TypeScript + Vue Router + Pinia + TailwindCSS
- 数据层: SQLite（业务 + L2 缓存）、本地文件系统（上传文件）
- 认证: argon2 密码哈希 + HttpOnly 会话 Cookie

---

## 子计划分解与依赖关系

```
A1 (基础设施) ──► A2 (认证) ──► A3 (小说管理) ──► A4 (阅读+翻译) ──► A6 (集成部署)
                                                                │
                                                          A5 (前端) ──┘
```

| # | 子计划文件 | 产出 | 依赖 |
|---|-----------|------|------|
| A1 | `2026-05-21-a1-infrastructure.md` | 可运行的 Rust 服务器 + 健康检查 + 数据库连接 | 无 |
| A2 | `2026-05-21-a2-auth.md` | 完整认证系统 + 管理员 CLI | A1 |
| A3 | `2026-05-21-a3-novel.md` | 小说上传/解析/CRUD/下载 | A1, A2 |
| A4 | `2026-05-21-a4-reader-translation.md` | 阅读器 + 翻译系统 + 缓存 | A1, A2, A3 |
| A5 | `2026-05-21-a5-frontend.md` | 完整 Vue 前端应用 | A1~A4 API 就绪 |
| A6 | `2026-05-21-a6-integration.md` | 前后端集成 + 单服务部署 + E2E | A1~A5 |

---

## 全局文件结构

```text
elab-rs/
  Cargo.toml                  # workspace root
  server/
    Cargo.toml                # Rust 后端 crate
    src/
      main.rs                 # 入口：启动服务器
      app.rs                  # Axum Router 组装
      config.rs               # 环境变量配置
      error.rs                # 统一错误类型
      extractors.rs           # 自定义 Axum Extractors
      state.rs                # AppState 定义
      db/
        mod.rs                # SQLite 连接池初始化
      storage.rs              # 文件系统路径管理
      audit.rs                # 审计日志工具
      modules/
        mod.rs                # 模块注册
        auth/
          mod.rs
          models.rs           # User, Session 等数据结构
          routes.rs           # 路由定义
          handlers.rs         # 请求处理
          session.rs          # 会话 Cookie 管理
          middleware.rs       # 鉴权中间件
        novel/
          mod.rs
          models.rs
          routes.rs
          handlers.rs
          parser/
            mod.rs
            epub.rs           # EPUB 解析
            pdf.rs            # PDF 文本提取
        reader/
          mod.rs
          models.rs
          routes.rs
          handlers.rs
        translation/
          mod.rs
          models.rs
          routes.rs
          handlers.rs
          service.rs          # 翻译编排逻辑
          providers/
            mod.rs            # trait TranslateProvider
            openai_chat.rs    # OpenAI ChatCompletions
            openai_responses.rs # OpenAI Responses API
          cache.rs            # L1 内存 + L2 SQLite 缓存
      admin.rs                # 管理 CLI 子命令
    migrations/
      001_users.sql
      002_folders.sql
      003_novels.sql
      004_chapters_or_pages.sql
      005_reading_progress.sql
      006_translation_glossary.sql
      007_translation_segments.sql
      008_translation_jobs.sql
      009_audit_logs.sql
  web/
    package.json
    vite.config.ts
    tsconfig.json
    index.html
    src/
      main.ts
      App.vue
      env.d.ts
      router/
        index.ts
      stores/
        auth.ts
        library.ts
        reader.ts
        translation.ts
        settings.ts
      api/
        client.ts             # Axios 实例 + 拦截器
        auth.ts
        novels.ts
        reader.ts
        translation.ts
      pages/
        LoginPage.vue
        RegisterPage.vue
        LibraryPage.vue
        ReaderPage.vue
        SettingsPage.vue
      components/
        NavBar.vue
        BookCard.vue
        TocSidebar.vue
        ProgressBar.vue
        TranslationPanel.vue
        GlossaryEditor.vue
        FileUploader.vue
      composables/
        useTheme.ts
        useResponsive.ts
      styles/
        variables.css
        themes.css
        main.css
  docs/
    design.md
    superpowers/
      plans/
        ...
  .env.example
  .gitignore
```

---

## 里程碑映射

### Phase A — MVP（本计划覆盖范围）
- [x] A1 基础设施：服务器骨架、配置、数据库、错误处理
- [x] A2 认证：注册（含邮箱验证码）、登录、会话、鉴权中间件、管理员 CLI
- [x] A3 小说管理：上传、EPUB/PDF 解析、CRUD、下载、封面、文件夹
- [x] A4 阅读与翻译：目录、段落读取、进度、即时翻译、L1/L2 缓存
- [x] A5 前端：Vue 3 应用、认证页面、图书馆、阅读器、翻译 UI
- [x] A6 集成部署：前后端合并构建、systemd、E2E 验收

### Phase B — 增强（后续计划）
- 术语管理（前后端）
- 预翻译任务调度
- 手动重翻译与局部缓存失效
- 限流、安全头、审计日志
- 集成测试

### Phase C — 扩展（后续计划）
- Anthropic 适配器
- PDF 文本抽取优化
- 模型策略模板与成本统计

---

## 执行建议

每个子计划独立成文件，包含：
- 精确的文件路径
- 每个步骤的完整代码
- 测试命令与预期输出
- 提交指令

**按 A1 → A2 → A3 → A4 → A5 → A6 顺序执行。** A5（前端）可在 A3 完成后与 A4 并行开始。
