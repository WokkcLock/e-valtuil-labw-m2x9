# 在线小说阅读网站设计文档（v1）

## 1. 目标与约束

### 1.1 项目目标
构建一个可部署在单台 VPS 的在线小说阅读网站，支持用户上传小说、跨端阅读与可选 AI 翻译。项目面向个人使用，优先可运行、可维护、可扩展。

### 1.2 v1 必达能力
- 支持文件类型：`epub`、`pdf`。
- 支持终端：桌面浏览器、手机浏览器、平板浏览器。
- 阅读器能力：目录、进度条、夜间模式、断点续读。
- 翻译能力：即时翻译、预翻译、术语标注、手动重翻译。
- 小说管理：上传、下载、删除、文件夹分类。
- 基本登录鉴权：本地账号密码，支持可配置注册开关。

### 1.3 非目标（v1 不做）
- 不做 OAuth 第三方登录。
- 不做多服务拆分与分布式缓存。
- 不做复杂 PDF 版面还原和高精度 OCR。

### 1.4 技术约束
- 后端：Rust。
- 前端：Vue。
- 数据库：SQLite。
- 缓存：内存 + SQLite。
- 部署：单机单进程，单服务提供 API 与前端静态文件。

---

## 2. 总体架构

### 2.1 技术栈
- 后端：`axum + tokio + tower-http + sqlx(sqlite) + tracing`。
- 前端：`Vue 3 + Vite + Vue Router + Pinia`。
- 数据层：`SQLite`（业务 + L2 缓存）、本地文件系统（上传小说与封面文件）。
- 认证：`argon2` 密码哈希 + HttpOnly 会话 Cookie。

### 2.2 单服务架构
单个 Rust 进程承担：
- REST API 服务。
- 静态文件服务（`/assets/*`）。
- SPA 路由兜底（未知路径返回 `index.html`）。
- 后台异步任务（预翻译队列）。

### 2.3 架构结论
- 采用前后端分离开发、单服务部署：前端独立构建，产物由 Rust 服务托管。
- 单进程承担 API、静态资源、SPA 路由兜底与后台任务，降低部署和运维复杂度。
- 所有核心状态（用户、书籍、进度、翻译缓存）统一落盘 SQLite，保证重启后可恢复。

### 2.4 关键请求链路
1. 用户登录后上传小说。
2. 后端解析目录并入库，封面抽取（epub）。
3. 用户阅读章节，保存进度。
4. 触发即时翻译；命中 L1/L2 缓存则直接返回。
5. 未命中则调用 OpenAI，写入缓存，并异步预翻译后续片段。

---

## 3. 模块划分

### 3.1 后端模块
- `auth`：注册、登录、会话、鉴权中间件。
- `novel`：上传、解析、元信息管理、下载删除。
- `reader`：目录读取、章节/分页读取、阅读进度。
- `translation`：翻译适配层、上下文构建、重翻译。
- `cache`：L1/L2 查询、写入、失效策略。
- `jobs`：预翻译任务调度与状态机。
- `storage`：文件系统路径管理、上传安全检查。
- `audit`：审计日志记录。

### 3.2 前端模块
- `auth`：登录页、注册页（按开关显示）、会话初始化。
- `library`：小说列表、文件夹筛选、上传下载。
- `reader`：章节视图、进度条、夜间模式、字体设置。
- `translation`：翻译开关、术语管理、重翻译控制面板。
- `settings`：模型参数、预翻译策略设置。

### 3.3 建议目录结构
```text
elab-rs/
  server/
    src/
      main.rs
      app.rs
      config.rs
      modules/
        auth/
        novel/
        reader/
        translation/
        cache/
        jobs/
        audit/
      db/
        migrations/
      static/            # 前端构建产物
  web/
    src/
      pages/
      components/
      stores/
      router/
      api/
  docs/
    design.md
```

---

## 4. 数据模型

### 4.1 核心实体与字段

#### `users`
- `id` (TEXT, pk, uuid)
- `email` (TEXT, unique)
- `password_hash` (TEXT)
- `email_verified_at` (INTEGER, nullable)
- `created_at` (INTEGER, unix ts)
- `updated_at` (INTEGER)

#### `email_verification_codes`
- `id` (TEXT, pk)
- `email` (TEXT)
- `code_hash` (TEXT)
- `purpose` (TEXT: `register`)
- `expires_at` (INTEGER)
- `used_at` (INTEGER, nullable)
- `attempt_count` (INTEGER, default 0)
- `created_at` (INTEGER)

#### `folders`
- `id` (TEXT, pk)
- `user_id` (TEXT, fk users.id)
- `name` (TEXT)
- `created_at` (INTEGER)

#### `novels`
- `id` (TEXT, pk)
- `user_id` (TEXT, fk)
- `folder_id` (TEXT, nullable fk)
- `title` (TEXT)
- `author` (TEXT, nullable)
- `format` (TEXT: `epub|pdf`)
- `source_filename` (TEXT)
- `storage_path` (TEXT)
- `cover_path` (TEXT, nullable)
- `filesize_bytes` (INTEGER)
- `created_at` (INTEGER)
- `updated_at` (INTEGER)

#### `chapters_or_pages`
- `id` (TEXT, pk)
- `novel_id` (TEXT, fk)
- `idx` (INTEGER) 章节号或页号
- `title` (TEXT, nullable)
- `source_text` (TEXT)
- `source_text_hash` (TEXT, sha256)
- `char_count` (INTEGER)

#### `reading_progress`
- `id` (TEXT, pk)
- `user_id` (TEXT, fk)
- `novel_id` (TEXT, fk)
- `chapter_or_page_idx` (INTEGER)
- `offset_in_segment` (INTEGER)
- `updated_at` (INTEGER)
- unique: `(user_id, novel_id)`

#### `translation_glossary`
- `id` (TEXT, pk)
- `user_id` (TEXT, fk)
- `novel_id` (TEXT, fk, nullable: 全局词表)
- `source_term` (TEXT)
- `target_term` (TEXT)
- `term_type` (TEXT: `person|place|term|alias`)
- `note` (TEXT, nullable)
- `version` (INTEGER)
- `updated_at` (INTEGER)

#### `translation_results`
- `id` (TEXT, pk)
- `user_id` (TEXT)
- `novel_id` (TEXT)
- `chapter_or_page_id` (TEXT)
- `range_start` (INTEGER)
- `range_end` (INTEGER)
- `direction` (TEXT: `src->dst`)
- `model_provider` (TEXT)
- `model_name` (TEXT)
- `prompt_version` (INTEGER)
- `glossary_version` (INTEGER)
- `source_text_hash` (TEXT)
- `translated_text` (TEXT)
- `cache_key` (TEXT, unique)
- `status` (TEXT: `ready|invalidated`)
- `created_at` (INTEGER)

#### `translation_jobs`
- `id` (TEXT, pk)
- `user_id` (TEXT)
- `novel_id` (TEXT)
- `status` (TEXT: `queued|running|retrying|done|failed|cancelled`)
- `retry_count` (INTEGER)
- `max_retries` (INTEGER)
- `last_error_message` (TEXT, nullable)
- `job_kind` (TEXT: `prefetch_chapters|retranslate_sections`)
- `workset_json` (TEXT, JSON 字符串数组，当前 attempt 待处理目标集)
- `attempt_total` (INTEGER)
- `attempt_done` (INTEGER)
- `last_error_code` (TEXT, nullable, 结构化错误码)
- `created_at` (INTEGER)
- `updated_at` (INTEGER)

### 4.2 关键索引
- `novels(user_id, created_at desc)`
- `chapters_or_pages(novel_id, idx)`
- `translation_results(cache_key)` unique
- `translation_jobs(user_id, status, created_at desc)`
- `email_verification_codes(email, purpose, created_at desc)`

---

## 5. API 设计

### 5.1 约定
- 前缀：`/api/v1`
- 认证：会话 Cookie（`HttpOnly`, `Secure`, `SameSite=Lax`）
- 返回结构：
```json
{
  "code": 0,
  "message": "ok",
  "data": {}
}
```
- 错误结构：
```json
{
  "code": 40001,
  "message": "invalid_input",
  "data": null
}
```

### 5.2 鉴权
- `POST /auth/register/send-code`
- `POST /auth/register`
- `POST /auth/login`
- `POST /auth/logout`
- `GET /auth/session`

注册开关规则：
- `AUTH_REGISTRATION_ENABLED=false` 时：
  - `POST /auth/register/send-code` 与 `POST /auth/register` 返回 `403 registration_disabled`。
  - 仅允许已存在账号登录（例如通过管理员命令创建）。
- `AUTH_REGISTRATION_ENABLED=true` 时：
  - 注册必须先请求邮箱验证码，再提交验证码完成注册。

示例：`POST /auth/register/send-code`
```json
{
  "email": "user@example.com"
}
```

示例：`POST /auth/register`
```json
{
  "email": "user@example.com",
  "password": "***",
  "verification_code": "123456"
}
```

示例：`POST /auth/login`
```json
{
  "email": "user@example.com",
  "password": "***"
}
```
响应：
```json
{
  "code": 0,
  "message": "ok",
  "data": {
    "user": {
      "id": "u_xxx",
      "email": "user@example.com"
    }
  }
}
```

### 5.3 书籍
- `POST /novels/upload` (`multipart/form-data`)
- `GET /novels`
- `GET /novels/{novel_id}`
- `DELETE /novels/{novel_id}`
- `GET /novels/{novel_id}/download`
- `GET /novels/{novel_id}/cover`
- `PATCH /novels/{novel_id}/folder`

### 5.4 阅读
- `GET /novels/{novel_id}/toc`
- `GET /novels/{novel_id}/segments?idx={chapter_or_page_idx}`
- `GET /novels/{novel_id}/progress`
- `PUT /novels/{novel_id}/progress`

`PUT /novels/{novel_id}/progress` 请求示例：
```json
{
  "chapter_or_page_idx": 12,
  "offset_in_segment": 340
}
```

### 5.5 翻译
- `POST /translation/instant`
- `POST /translation/prefetch`
- `POST /translation/retranslate`
- `GET /translation/jobs/{job_id}`
- `GET /translation/glossary?novel_id={id}`
- `POST /translation/glossary`
- `PUT /translation/glossary/{id}`
- `DELETE /translation/glossary/{id}`

`POST /translation/instant` 请求示例：
```json
{
  "novel_id": "n_xxx",
  "chapter_or_page_id": "cp_xxx",
  "range_start": 0,
  "range_end": 800,
  "source_text": "...",
  "direction": "zh->en",
  "provider": "openai",
  "api_mode": "responses",
  "model": "gpt-4.1-mini"
}
```

---

## 6. 翻译系统设计

### 6.1 Provider 适配层
统一接口：
```text
translate(request: TranslationRequest) -> TranslationResponse
```
- `OpenAIResponsesAdapter`
- `OpenAIChatCompletionsAdapter`
- `AnthropicAdapter`（v1 预留，不强制启用）

### 6.2 上下文工程（固定拼装顺序）
1. 系统提示模板（prompt_version）。
2. 用户翻译偏好（目标语言、语气）。
3. 术语表（人名/地名/专有名词映射）。
4. 前文窗口（前 N 段摘要或原文）。
5. 当前待翻译文本。

### 6.3 分段策略
- 默认按字符数切段（例如 600~1000 字符）。
- 尽量按句号/段落边界切分，减少语义截断。
- 每段写入 `source_text_hash`，用于缓存与重翻译判定。

### 6.4 手动重翻译规则
- 仅失效目标片段（`chapter_or_page_id + range + prompt_version + glossary_version + model`）。
- 其他片段缓存不失效。
- 重翻译写新记录，旧记录可标记 `invalidated` 以审计回溯。

### 6.5 失败与重试
- 网络/限流错误：指数退避，最多 3 次。
- 业务错误：直接失败，写 `translation_jobs.last_error_message` 和 `last_error_code`。
- 超时：单段超时可配置（默认 20s）。

---

## 7. 缓存策略

### 7.1 双层缓存
- L1：进程内内存缓存（LRU + TTL），命中优先返回。
- L2：SQLite 持久缓存（`translation_results`），跨重启可复用。

### 7.2 缓存键
缓存键组成：
```text
book/chapter/range + source_text_hash + model + prompt_version + glossary_version + direction
```
建议最终序列化后再做 `sha256` 得到 `cache_key`。

### 7.3 读写流程
1. 查 L1。
2. miss 查 L2。
3. miss 调用 Provider。
4. 成功写 L2，再回填 L1。

### 7.4 预翻译机制
- 触发时机：用户阅读当前段后，异步预取后续 N 章。
- 配置项（TOML）：
  - `prefetch_window_size`（默认 3）
  - `prefetch_concurrency`（默认 2）
- 任务进入 `translation_jobs`，前端轮询进度。

### 7.5 防缓存击穿
- 单 key 请求合并（in-flight dedup）。
- 热点 key 短期互斥锁，避免并发重复调用外部 API。

---

## 8. 阅读器体验设计

### 8.1 页面与交互
- 图书馆页：列表、搜索、文件夹过滤、上传入口。
- 阅读页：目录侧栏、正文区、进度条、翻译区、设置面板。

### 8.2 阅读能力
- 目录跳转：epub 按章节，pdf 按页码。
- 进度条：实时更新 + 防抖写入（例如 1.5s）。
- 夜间模式：深色主题 + 对比度可读性保障。
- 字体/行宽/字号：前端本地保存 + 服务端可选同步。

### 8.3 多端适配
- 断点建议：`<768` 手机，`768~1024` 平板，`>1024` 桌面。
- 手机端目录改抽屉模式；平板端保留可折叠侧栏。
- 触控优化：较大点击区域与滑动翻段。

### 8.4 断点续读一致性
- 以服务端 `reading_progress` 为最终真值。
- 前端本地临时缓存仅用于弱网恢复。
- 冲突策略：`updated_at` 新者覆盖旧者。

---

## 9. 安全与鉴权

### 9.1 认证流程
- 注册开关：
  - `AUTH_REGISTRATION_ENABLED=false`：关闭公开注册，只允许管理员预置用户。
  - `AUTH_REGISTRATION_ENABLED=true`：开启公开注册，且强制邮箱验证码。
- 邮箱验证码注册流程（开启注册时）：
  1. `POST /auth/register/send-code` 请求验证码。
  2. 服务端生成 6 位数字验证码，仅存 `code_hash`，明文只用于发送邮件。
  3. 验证码 TTL 默认 10 分钟，单邮箱重发冷却默认 60 秒，最大尝试默认 5 次。
  4. `POST /auth/register` 提交邮箱、密码、验证码；校验成功后创建用户并写入 `email_verified_at`。
- 登录：校验后创建会话记录，返回会话 Cookie。
- 鉴权：中间件校验 Cookie -> session -> user。

### 9.2 上传安全
- 白名单 MIME/扩展名：仅 `epub`、`pdf`。
- 文件大小限制：默认 `50MB`（可配置）。
- 存储路径隔离：按用户目录存放，文件名随机化。
- 禁止路径穿越：清洗用户文件名，永不信任客户端路径。

### 9.3 基础防护
- 限流：登录、上传、翻译接口分别限流。
- CORS：仅允许站点自身域名。
- CSRF：同站 Cookie + 必要时增加 CSRF Token。
- 安全头：`tower-http` 设置 `X-Frame-Options` 等头。

### 9.4 审计日志字段
- `user_id`
- `action`（login/register/send_code/admin_create_user/upload/translate/retranslate/delete）
- `resource_id`
- `ip`
- `user_agent`
- `result`（success/fail）
- `created_at`

### 9.5 服务器直加用户命令（管理员）
- 用途：当注册关闭时，管理员可在服务器直接向 SQLite 创建账号。
- 命令示例：
  - `./novel-server admin user create --email user@example.com --password 'StrongPass!123'`
- 命令行为要求：
  - 按与注册一致的 Argon2 参数生成 `password_hash`。
  - 若邮箱已存在则返回失败，不覆盖旧密码。
  - 创建成功后默认写入 `email_verified_at=now`（因为属于管理员人工创建）。
  - 写入审计日志 `action=admin_create_user`。

---

## 10. 部署与运维

### 10.1 部署形态
- 交付物是 Docker 镜像 `ghcr.io/<owner>/<repo>/app`（三阶段构建：Rust 编译 → Node 前端 → Debian 运行时，GitHub Actions 构建并推到 GHCR），单个容器进程同时提供 API 与前端 SPA。
- VPS 上以普通用户 rootless Podman 运行容器（`deploy/podman/elab-app.service`，只发布 `127.0.0.1:8080`），宿主机 nginx + certbot 负责 HTTPS（`deploy/nginx/elab.conf`）；`deploy/compose.yml` + Caddy 是需要 Docker 的备选编排。
- VPS 目录 `/opt/novel/app/`：`backend-config.toml`、`elab-app.env`、`update.sh`、`runtime-data/`（SQLite、上传、封面，唯一需要备份的目录）。
- 本地开发用根目录 `docker-compose.yml`（带构建段）或 `cd server && cargo run`。
- 完整步骤（一次性准备、首次部署、账户、更新、备份、常见问题）见 `docs/deploy.md`。

### 10.2 配置项（TOML）
后端运行配置是 TOML 文件，**不再读取 `.env`**；`.env` 只给 Docker Compose 备选路线存编排变量（端口、UID、镜像源、bootstrap 用户）。配置文件查找顺序：

1. 环境变量 `BACKEND_CONFIG_PATH` 指向的文件（容器内固定为 `/app/backend-config.toml`）
2. `./backend-config.toml`
3. `./server/backend-config.toml`

**文件里的相对路径相对于进程 cwd**：本地要在 `server/` 下启动，`./runtime-data/` 才落在 `server/runtime-data/`；容器内 cwd 是 `/app`，对应挂载的 `/app/runtime-data`。开发配置见 `server/backend-config.toml`，生产模板见 `deploy/backend-config.production.toml`。

| 键 | 开发 / 生产值 | 说明 |
|---|---|---|
| `app_host` / `app_port` | `0.0.0.0` / `8080` | HTTP 监听地址；容器内保持不变 |
| `app_base_url` | 生产 `https://<域名>` | 前端来源；`app_cors_allow_any = false` 时作为 CORS 白名单，必须是合法 URL |
| `app_cors_allow_any` | `true` / `false` | 是否允许任意来源跨域，生产关闭 |
| `database_url` | `sqlite:./runtime-data/app.db?mode=rwc` | SQLite 连接串（WAL），相对 cwd |
| `upload_dir` / `cover_dir` | `./runtime-data/uploads` / `./runtime-data/covers` | 上传 EPUB 与封面目录，相对 cwd |
| `log_level` / `log_file` | `debug` / `info`；`./logs/app.log` | 日志等级（环境变量 `LOG_LEVEL` 可覆盖）与按天滚动的文件路径（生产配置放 `./runtime-data/logs/`：`/app` 随镜像更新被整体替换，Compose 备选路线里它还是 root 属主、普通用户建不了目录） |
| `session_ttl_seconds` / `session_cookie_secure` | `2592000` / 生产 `true` | 会话有效期；HTTPS 站点必须 `secure = true` |
| `auth_registration_enabled` | `false` | 自助注册，依赖 SMTP 验证码 |
| `auth_verify_code_ttl_seconds` / `auth_verify_code_resend_cooldown_seconds` / `auth_verify_code_max_attempts` | `600` / `60` / `5` | 验证码有效期、重发冷却、最大尝试次数 |
| `smtp_host` / `smtp_port` / `smtp_username` / `smtp_password` / `smtp_from` / `smtp_use_starttls` | 空 / `587` / … / `true` | SMTP 发信；`smtp_host` 留空即不发邮件 |
| `upload_max_mb` | `50` | 单文件上传上限；反代层请求体上限（nginx `client_max_body_size` / Caddyfile `request_body max_size`）须不小于此值 |
| `rate_limit_login_per_min` / `rate_limit_upload_per_min` / `rate_limit_translate_per_min` | `10` / `20` / `60` | 每分钟限流阈值 |
| `translation_target_language` | `Chinese Simplified` | 翻译目标语言（写入提示词） |
| `section_split_target_scalar_count` | `1000` | 分段目标长度（scalar 数） |
| `premium_worker_count` | `2` | 翻译 worker 并发数 |
| `cache_l1_enabled` / `cache_l1_capacity` / `cache_l1_ttl_seconds` | `true` / `2000` / `86400` | L1 内存缓存开关、容量、TTL |
| `[llm.api_types]` | `openai_chat = true`，其余 `false` | 设置页允许新建 / 装载的 provider 接口类型开关 |

- `[llm.active_provider]` 与 `[providers.*]` 只给 bench 用：bench 查找顺序为 `bench.toml` 的 `llm_config` → `server/crates/bench/llm.toml`（已 gitignore，存放真实 Key）→ `server/backend-config.toml`。Web 服务的 LLM provider 由用户在设置页配置并存 DB。

### 10.3 可观测性
- `tracing` 结构化日志：stderr（`journalctl -u elab-app`；Compose 路线 `docker compose logs -f app`）+ 文件 layer（`log_file`，按天滚动）。
- 指标：请求耗时、翻译耗时、缓存命中率、任务失败率。
- 健康检查：`GET /api/v1/health`。

### 10.4 备份策略
- 备份对象只有 `runtime-data/`（`app.db` + `uploads/` + `covers/`）：`systemctl stop elab-app` → 打包 → `systemctl start elab-app`，步骤见 `docs/deploy.md`。
- 上传文件目录增量备份。
- 恢复演练每月至少一次。

---

## 11. 测试与验收

### 11.1 单元测试
- 缓存键生成稳定性。
- L1/L2 命中与失效逻辑。
- 术语注入顺序与覆盖规则。
- 文本分段正确性。
- 鉴权边界（未登录拒绝、跨用户访问拒绝）。
- 验证码校验：过期码、错误码、超次数、已使用码。
- `AUTH_REGISTRATION_ENABLED` 开关行为分支。

### 11.2 集成测试
- 注册关闭：`/auth/register*` 返回 403，CLI 创建用户后可登录。
- 注册开启：发送验证码 -> 注册 -> 登录 -> 会话验证。
- 上传 epub/pdf -> 目录读取成功。
- 阅读进度保存与恢复。
- 翻译缓存复用（第二次请求不触发外部 API）。
- 手动重翻译仅影响目标片段。

### 11.3 端到端场景
- 新用户首次阅读 epub：封面、目录、夜间模式、进度续读。
- 连续翻页触发预翻译：验证后续段落响应变快与命中率提升。
- 修改术语后重翻译：仅相关片段更新，其他缓存保持可用。

### 11.4 验收指标（v1）
- 首屏加载（同城网络）：`< 2s`。
- 翻译响应：
  - 热缓存 p95 `< 300ms`
  - 冷请求 p95 `< 4s`（依赖外部模型波动）
- 缓存命中率（稳定使用后）：`> 70%`。
- 移动端关键交互通过率：`100%`（上传除外）。
- 单机资源（2000 本小说规模）：
  - 常驻内存 `< 1.5GB`
  - SQLite 文件可控增长并可归档。

---

## 12. 里程碑（MVP / 增强 / 扩展）

### 阶段 A：MVP（可上线）
- 完成登录鉴权（含注册开关、邮箱验证码注册、管理员命令行建用户）、本地上传、epub/pdf 基础阅读。
- 完成目录、进度条、夜间模式、断点续读。
- 完成 OpenAI 即时翻译 + L1/L2 缓存。
- 完成基本部署与健康检查。

### 阶段 B：增强（稳定可用）
- 完成术语管理、预翻译任务、任务进度查询。
- 完成手动重翻译与局部失效机制。
- 完成限流、安全头、审计日志。
- 完成核心集成测试与基础 E2E。

### 阶段 C：扩展（为后续演进预留）
- 接入 Anthropic 适配器。
- 优化 PDF 文本抽取质量。
- 增加模型策略模板与成本统计。
