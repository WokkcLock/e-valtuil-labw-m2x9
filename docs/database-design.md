# elab-rs 数据库与认证简化设计方案

> 本文档取代旧版 `docs/database-erd.md`（旧版仍包含已删除的 `translation_results` / `translation_glossary`），面向 **多翻译流水线并行 Bench + 生产单选上线** 架构，并同步将登录鉴权简化为 **无状态 JWT + 后台 CLI 建号（无自助注册）**。

---

## 1. 核心设计原则

1. **绝不为不同翻译流水线强造“大一统过程表”**
   不同流水线的数据形态差异极大（例如 `bootstrap_qa` 按 1,000 字句群切 `chapter_sections`，仿 LinguaGacha 路线按自然段切 `items` + 6 维警告 + 自启发种子账本，两阶段润色有初稿/终稿）。强行合并只会导致 Schema 膨胀且改一条线牵连全库。
2. **三层硬边界：公共业务壳层 + 极窄翻译 I/O 契约 + 流水线私有状态**
   - **A 层（应用业务表）**：账号、书架、系列、阅读进度、审计日志、用户 LLM provider 与流水线装载（2026-12 新增，见 4.12 / 4.13）。与翻译算法完全无关。
   - **B 层（翻译公共契约表）**：只保留 **3 张核心表**（`novels` / `chapters` / `translation_jobs`）+ 可选用户手写术语（`glossary_entries`）。阅读器、任务列表、`bench` 评测只依赖这层。
   - **C 层（流水线私有状态层）**：新增 **1 张通用 KV/JSON 表 `pipeline_states`**，按 `pipeline_name` 物理隔离，承接所有新流水线的切片、中间稿、警告、审校账本与断点状态；现有 `chapter_sections` 收口为 `bootstrap_qa` 历史专用表。
3. **认证极简化：无状态 JWT + 纯后台 CLI 建号**
   - 取消前端自助注册与邮箱验证码发信流程，直接删除 `email_verification_codes` 与 `sessions` 两张表及 SMTP 配置。
   - 保留 `users.token_version` 字段，用于改密或禁用账号时让旧 JWT 立即失效，兼顾无状态轻量与可控吊销。

---

## 2. 认证与用户管理现状核对 & 简化方案

### 2.1 当前代码现状（已核实）
- **自助注册**：代码里已有 `/api/v1/auth/register/send-code` 与 `/api/v1/auth/register`，但受 `backend-config.toml` 的 `auth_registration_enabled` 控制，**默认已关闭（`false`）**。
- **后台 CLI 建号**：**已经内置实现**（见 `server/crates/app/src/main.rs` 与 `admin.rs`），可直接在服务器上运行：
  ```bash
  ./app admin user create --email user@example.com --password 'your-password'
  ```
- **现有鉴权方式**：基于数据库 `sessions` 表的 Cookie Session。

### 2.2 简化为 JWT 后的目标设计
- **下线内容**：
  - 删除路由：`POST /api/v1/auth/register/send-code`、`POST /api/v1/auth/register`
  - 删除数据表：`sessions`、`email_verification_codes`
  - 删除配置项：`smtp_*`、`auth_registration_enabled`、`auth_verify_code_*`、`session_ttl_seconds`、`session_cookie_secure`
  - 新增配置项：`jwt_secret`（必填随机密钥）、`jwt_ttl_seconds`（如 `2592000` = 30 天）
- **保留极简认证接口**：
  - `POST /api/v1/auth/login`：校验 `email` + `password`（Argon2），签发 `HS256` JWT（前端可存 `Authorization: Bearer <token>` 或 `HttpOnly` Cookie）。
  - `GET /api/v1/auth/me`（或沿用 `/api/v1/auth/session` 兼容前端）：校验 JWT 并返回当前用户信息。
  - `POST /api/v1/auth/logout`：无状态 JWT 下直接清除 Cookie（或前端丢弃 Token）；如需强制全端踢下线，可将 `users.token_version + 1`。
- **JWT Payload 结构**：
  ```json
  {
    "sub": "u_0195xxxx",
    "email": "user@example.com",
    "ver": 1,
    "iat": 1765000000,
    "exp": 1767592000
  }
  ```
  - 每次鉴权只需做一次签名校验 +（可选）内存缓存的 `token_version` / `disabled` 检查，无需维护 `sessions` 过期清理。
- **后台 CLI 用户管理命令（推荐补齐）**：
  ```bash
  ./app admin user create --email <email> --password <password>
  ./app admin user list
  ./app admin user reset-password --email <email> --password <new_password>  # 自动 token_version += 1
  ./app admin user disable --email <email>                                   # 自动 token_version += 1
  ```

---

## 3. 目标数据库整体 ER 图

```mermaid
erDiagram
    users ||--o{ folders : owns
    users ||--o{ series : owns
    users ||--o{ novels : owns
    users ||--o{ reading_progress : tracks
    users ||--o{ translation_jobs : triggers
    users ||--o{ user_llm_providers : configures
    user_llm_providers ||--o{ user_pipeline_bindings : bound_by
    folders ||--o{ novels : contains
    series ||--o{ novels : groups
    novels ||--o{ chapters : contains
    novels ||--o{ reading_progress : tracked_by
    novels ||--o{ translation_jobs : processed_by
    novels ||--o{ pipeline_states : stores_private_state
    chapters ||--o{ chapter_sections : "legacy_bootstrap_qa_only"

    users {
        TEXT id PK
        TEXT email UK
        TEXT password_hash
        INTEGER token_version
        INTEGER is_disabled
        INTEGER created_at
        INTEGER updated_at
    }

    folders {
        TEXT id PK
        TEXT user_id FK
        TEXT name
        INTEGER created_at
    }

    series {
        TEXT id PK
        TEXT user_id FK
        TEXT name
        INTEGER created_at
    }

    novels {
        TEXT id PK
        TEXT user_id FK
        TEXT folder_id FK
        TEXT series_id FK
        TEXT title
        TEXT author
        TEXT format
        TEXT storage_path
        TEXT source_language
    }

    chapters {
        TEXT id PK
        TEXT novel_id FK
        INTEGER idx
        TEXT title
        TEXT translated_title
        TEXT source_text
        TEXT normalized_text
        INTEGER source_text_scalar_count
        TEXT summary
        TEXT translation_text
        TEXT translation_status
    }

    translation_jobs {
        TEXT id PK
        TEXT user_id FK
        TEXT novel_id FK
        TEXT pipeline_name
        TEXT job_kind
        TEXT status
        INTEGER progress_total
        INTEGER progress_done
        TEXT progress_unit
        TEXT checkpoint_json
        INTEGER created_at
        INTEGER updated_at
        TEXT mode
    }

    user_llm_providers {
        TEXT id PK
        TEXT user_id FK
        TEXT name UK
        TEXT kind
        TEXT base_url
        TEXT api_key
        TEXT chat_path
        TEXT headers_json
        INTEGER timeout_seconds
        INTEGER stream
        TEXT default_model
        REAL default_temperature
        TEXT models_json
        INTEGER rate_limit_per_min
        INTEGER max_concurrency
        INTEGER created_at
        INTEGER updated_at
    }

    user_pipeline_bindings {
        TEXT user_id PK
        TEXT pipeline_name PK
        TEXT slot PK
        TEXT provider_id FK
        TEXT model
        INTEGER updated_at
    }

    pipeline_states {
        INTEGER id PK
        TEXT novel_id
        TEXT pipeline_name
        TEXT scope_type
        TEXT scope_id
        TEXT state_key
        TEXT payload_json
        INTEGER updated_at
    }

    glossary_entries {
        TEXT id PK
        TEXT scope_type
        TEXT scope_id
        TEXT source_term
        TEXT target_term
        TEXT term_type
        TEXT prompt_hint
        TEXT description
        TEXT status
        TEXT origin
        INTEGER priority
    }

    reading_progress {
        TEXT id PK
        TEXT user_id FK
        TEXT novel_id FK
        INTEGER chapter_idx
        INTEGER scroll_y
        INTEGER updated_at
    }

    chapter_sections {
        TEXT id PK
        TEXT chapter_id FK
        TEXT novel_id
        INTEGER idx
        TEXT source_text
        TEXT translation_text
        TEXT translation_status
    }
```

---

## 4. 逐表详细 DDL 与字段说明

### A 层：应用公共业务表

#### 4.1 `users`（用户表 — 简化版）
```sql
CREATE TABLE users (
    id            TEXT    PRIMARY KEY,
    email         TEXT    NOT NULL UNIQUE,
    password_hash TEXT    NOT NULL,
    token_version INTEGER NOT NULL DEFAULT 1, -- 改密/踢下线时 +1，立即作废旧 JWT
    is_disabled   INTEGER NOT NULL DEFAULT 0, -- 0=正常, 1=禁用
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch())
);
```
- 说明：去掉 `email_verified_at`（后台 CLI 建号默认即有效账号）；`sessions` 与 `email_verification_codes` 整表移除。

#### 4.2 `folders`（书架文件夹 — 沿用现状）
```sql
CREATE TABLE folders (
    id         TEXT    PRIMARY KEY,
    user_id    TEXT    NOT NULL,
    name       TEXT    NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX idx_folders_user_id ON folders(user_id);
```

#### 4.3 `series`（小说系列分组 — 沿用现状）
```sql
CREATE TABLE series (
    id         TEXT    PRIMARY KEY,
    user_id    TEXT    NOT NULL,
    name       TEXT    NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX idx_series_user_id ON series(user_id);
```
- 用途：将同系列多卷小说归组（例如《小市民》全系列），供跨卷共享用户术语。

#### 4.4 `reading_progress`（阅读进度 — 沿用现状）
```sql
CREATE TABLE reading_progress (
    id          TEXT    PRIMARY KEY,
    user_id     TEXT    NOT NULL,
    novel_id    TEXT    NOT NULL,
    chapter_idx INTEGER NOT NULL DEFAULT 0,
    scroll_y    INTEGER NOT NULL DEFAULT 0,
    updated_at  INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE (user_id, novel_id)
);
```

#### 4.5 `audit_logs`（轻量操作审计 — 沿用现状，可选）
```sql
CREATE TABLE audit_logs (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id     TEXT,
    action      TEXT    NOT NULL,
    resource_id TEXT,
    ip          TEXT,
    user_agent  TEXT,
    result      TEXT    NOT NULL CHECK (result IN ('success', 'fail')),
    created_at  INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX idx_audit_user_action ON audit_logs(user_id, action, created_at DESC);
```

---

### B 层：翻译公共契约表（窄接口）

#### 4.6 `novels`（小说元信息 — 公共输入，沿用现状）
```sql
CREATE TABLE novels (
    id              TEXT    PRIMARY KEY,
    user_id         TEXT    NOT NULL,
    folder_id       TEXT,
    series_id       TEXT,
    title           TEXT    NOT NULL,
    author          TEXT,
    format          TEXT    NOT NULL CHECK (format = 'epub'),
    source_filename TEXT    NOT NULL,
    storage_path    TEXT    NOT NULL, -- 原始 EPUB 文件路径，支持流水线按需读取原生结构/AST
    cover_path      TEXT,
    filesize_bytes  INTEGER NOT NULL,
    source_language TEXT,             -- 可选：流水线识别后回写，如 'Japanese' / 'English'
    created_at      INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at      INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX idx_novels_user_created ON novels(user_id, created_at DESC);
```

#### 4.7 `chapters`（章节原文与最终译文 — 公共输入 & 公共输出）
```sql
CREATE TABLE chapters (
    id                       TEXT    PRIMARY KEY,
    novel_id                 TEXT    NOT NULL,
    idx                      INTEGER NOT NULL, -- 0-based 章节序
    title                    TEXT,             -- 原文章节标题
    translated_title         TEXT,             -- [可选扩展] 译文章节标题（NULL 时前端回退显示 title）
    source_text              TEXT    NOT NULL, -- 公共原文输入
    normalized_text          TEXT    NOT NULL, -- 归一化原文
    source_text_scalar_count INTEGER NOT NULL,
    summary                  TEXT,             -- [可选] 章节摘要
    translation_text         TEXT    NOT NULL DEFAULT '',             -- 公共最终译文输出（阅读器与 bench 唯一必读）
    translation_status       TEXT    NOT NULL DEFAULT 'no_translate'  -- no_translate | translating | translated | qa_failed
);
CREATE INDEX idx_chapters_novel_idx ON chapters(novel_id, idx);
```
- **核心契约**：阅读器（`GET /api/v1/novels/{id}/toc`、`GET /api/v1/translation/chapter/{chapter_id}`）与 `bench` 评测对齐器只强依赖 `chapters.translation_text` 与 `chapters.translation_status`。任何新流水线只要把整章最终译文写回这里，即可无缝接入前端阅读与评测体系。

#### 4.8 `translation_jobs`（统一翻译任务与通用进度 — 核心解耦表）
```sql
CREATE TABLE translation_jobs (
    id              TEXT    PRIMARY KEY,
    user_id         TEXT    NOT NULL,
    novel_id        TEXT    NOT NULL,
    pipeline_name   TEXT    NOT NULL DEFAULT 'bootstrap_qa', -- 绑定创建该任务的流水线名，防重启错配
    job_kind        TEXT    NOT NULL DEFAULT 'premium',      -- 兼容存量接口查询
    mode            TEXT    NOT NULL DEFAULT 'translate',    -- translate | analyze | retranslate（20261215000001 新增）
    status          TEXT    NOT NULL DEFAULT 'queued',       -- queued | bootstrap | translating | done | cancelled | failed
    progress_total  INTEGER NOT NULL DEFAULT 0,              -- 通用总单元数（由流水线自行上报）
    progress_done   INTEGER NOT NULL DEFAULT 0,              -- 通用已完成单元数
    progress_unit   TEXT    NOT NULL DEFAULT 'section',      -- 'section' | 'paragraph' | 'chapter'
    checkpoint_json TEXT    NOT NULL DEFAULT '',             -- 轻量级任务断点（大量状态放 pipeline_states）
    created_at      INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at      INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX idx_jobs_user_status ON translation_jobs(user_id, status, created_at DESC);
```
- **解决的问题**：此前 `GET /api/v1/tasks/{id}` 硬编码执行 `SELECT COUNT(*) FROM chapter_sections` 来算进度，导致不走 `chapter_sections` 的新流水线永远显示进度异常。改为读取 `progress_total / progress_done`（老任务 `progress_total == 0` 时回退数 `chapter_sections`）后，`api` 层与具体流水线彻底解耦。

#### 4.9 `glossary_entries`（公共用户术语约束 — 沿用现状，厘清边界）
```sql
CREATE TABLE glossary_entries (
    id          TEXT    PRIMARY KEY,
    scope_type  TEXT    NOT NULL, -- 'global' | 'series' | 'novel' | 'chapter'
    scope_id    TEXT,             -- global 时为 NULL
    source_term TEXT,
    target_term TEXT,
    term_type   TEXT    NOT NULL, -- 'person' | 'place' | 'term' | 'style' | 'alias'
    prompt_hint TEXT,
    description TEXT,
    status      TEXT    NOT NULL, -- 'approved' | 'frozen' | 'rejected' | 'superseded'
    origin      TEXT    NOT NULL, -- 'user' | 'manual' | 'bootstrap_agent' | 'review_agent'
    priority    INTEGER NOT NULL DEFAULT 0,
    note        TEXT,
    created_at  INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at  INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX idx_glossary_scope ON glossary_entries(scope_type, scope_id, status, priority DESC);
```
- **边界约定**：
  - `origin IN ('user', 'manual')`：属于**用户手工指定的公共约束**，所有流水线均应尊重读取。
  - `origin = 'bootstrap_agent'`：属于 `bootstrap_qa` 私有产出；新流水线可忽略它，把自己的动态术语存在 `pipeline_states` 中，避免不同流水线的自动术语互相污染。

---

### C 层：流水线私有状态层

#### 4.10 `pipeline_states`（新增唯一通用表 — 服务所有新流水线）
```sql
CREATE TABLE pipeline_states (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    novel_id      TEXT    NOT NULL,
    pipeline_name TEXT    NOT NULL, -- 严格命名空间隔离，如 'jsonl_window' / 'two_pass_polish'
    scope_type    TEXT    NOT NULL, -- 'novel' | 'chapter' | 'job'
    scope_id      TEXT    NOT NULL, -- novel_id / chapter_id / job_id
    state_key     TEXT    NOT NULL, -- 槽位名，如 'items' / 'glossary' / 'warnings' / 'review_seeds'
    payload_json  TEXT    NOT NULL, -- 流水线私有强类型 Rust 结构体序列化 JSON
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE (novel_id, pipeline_name, scope_type, scope_id, state_key)
);

CREATE INDEX idx_pipeline_states_novel
    ON pipeline_states(novel_id, pipeline_name, scope_type);
```

**不同流水线的私有状态映射示例**：

| 流水线 | `scope_type` | `scope_id` | `state_key` | `payload_json` 内容 |
| --- | --- | --- | --- | --- |
| `jsonl_window`（仿 LinguaGacha） | `chapter` | `ch_xxx` | `items` | 本章自然段列表 `[{idx, src, dst, status, retry_count}]`（支持部分落库与断点续跑） |
| `jsonl_window` | `chapter` | `ch_xxx` | `warnings` | 6 维程序警告结果 `[{item_idx, code, detail}]` |
| `jsonl_window` | `novel` | `n_xxx` | `glossary` | 本流水线提取的术语与适用条件 |
| `jsonl_window` | `novel` | `n_xxx` | `review_seeds` | 自启发审校种子账本 `{completed_rounds, seeds}` |
| `two_pass_polish`（初翻+润色） | `chapter` | `ch_xxx` | `draft` | 第 1 阶段直译初稿 + 术语命中记录 |
| `two_pass_polish` | `chapter` | `ch_xxx` | `polished` | 第 2 阶段文学润色终稿 |

#### 4.11 `chapter_sections`（存量表 — 收口为 `bootstrap_qa` 私有过程表）
- 保持现有结构不变以兼容老库和 `bootstrap_qa` 流水线。
- **解耦建议**：
  - 新流水线一律不读写 `chapter_sections`；
  - 后续若主推新流水线，可把上传 EPUB 时预切 `chapter_sections` 的逻辑移入 `BootstrapQaPipeline::run` 内按需惰性初始化，使上传入库只写 `novels` + `chapters`。

#### 4.12 `user_llm_providers`（用户 LLM provider 配置 — 设置页维护，migration `20261216000001`）
```sql
CREATE TABLE user_llm_providers (
    id                       TEXT    PRIMARY KEY,
    user_id                  TEXT    NOT NULL,
    name                     TEXT    NOT NULL,
    kind                     TEXT    NOT NULL,                    -- 'openai_chat' | 'openai_responses' | 'anthropic'（后两者仅开关准入，未实现）
    base_url                 TEXT    NOT NULL,
    api_key                  TEXT    NOT NULL,                    -- 明文存储（当前决定，见下）
    chat_path                TEXT    NOT NULL DEFAULT '/chat/completions',
    headers_json             TEXT    NOT NULL DEFAULT '{}',       -- 额外请求头，JSON 对象
    timeout_seconds          INTEGER NOT NULL DEFAULT 20,
    stream                   INTEGER NOT NULL DEFAULT 1,
    default_model            TEXT    NOT NULL,
    default_temperature      REAL    NOT NULL DEFAULT 0.3,
    models_json              TEXT    NOT NULL DEFAULT '{}',       -- 额外可选模型 {"<model>": {参数覆盖}}
    rate_limit_per_min       INTEGER,                             -- NULL = 不限
    max_concurrency          INTEGER,                             -- NULL = 不限
    created_at               INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at               INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE (user_id, name)
);
```
- **分段长度不在这张表**：原 `bootstrap_segment_size` / `translation_segment_size` 两列已由 `20261216000002_drop_provider_segment_sizes.sql` 删除——「一次调用塞多少文本」是流水线策略，由各流水线的 params（`bootstrap_qa` → `BootstrapQaParams`）控制。
- **接口类型开关**：TOML `[llm.api_types]` 决定每种 `kind` 能否新建 / 装载；接口返回的 provider 带 `enabled`（该行类型是否仍开着），关闭时存量行保留但不可装载、测连接报错。
- **定位**：Web 服务里的 provider 归属**用户**（每用户各自维护 key / base_url / 模型），字段与 TOML `[providers.*]` 一一对应；TOML 的 `[llm]` / `[providers.*]` 现在只给 `bench` 用。前端设置页通过 `/api/v1/llm/providers` 增删改，`POST /llm/providers/{id}/test` 用同一份配置发一次最小请求测连接（返回 `{ok, model, latency_ms, error}`）。
- **`api_key` 明文入库**：当前决定不加密（单机自托管，库文件本身就在管理员手里）。接口返回一律经 `common::user_llm::mask_secret` 打码；编辑时 `api_key` 留空表示沿用旧值。若将来要加密，只需改 `provider_config_from_row` 一处。
- **`models_json`**：额外可选模型，形如 `{"<model>": {参数覆盖}}`；接口下发的 `model_options = [default_model] + 排序后的额外模型名`，装载时只能从中选。
- **缓存失效**：`ProviderResolver` 以 `(provider_id, updated_at, model)` 为键缓存 `LlmClient`（含限流器），本行任何更新都会刷新 `updated_at`，旧客户端自然被丢弃。
- **删除语义**：仍被任何流水线槽位装载的 provider 不能删（`DELETE /llm/providers/{id}` 返回 409 `provider_in_use`，列出 `pipeline[slot]`），需先解除装载。

#### 4.13 `user_pipeline_bindings`（流水线装载 — 每用户 / 每流水线 / 每槽位一行）
```sql
CREATE TABLE user_pipeline_bindings (
    user_id       TEXT    NOT NULL,
    pipeline_name TEXT    NOT NULL, -- 必须是 PipelineRegistry 里已注册的名
    slot          TEXT    NOT NULL, -- 对应 TranslationPipeline::llm_slots() 的 key，如 'translate'
    provider_id   TEXT    NOT NULL, -- 指向 user_llm_providers.id（无外键，业务层保证同用户）
    model         TEXT,             -- NULL → 用 provider 的 default_model
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (user_id, pipeline_name, slot)
);
```
- **语义**：流水线只声明自己需要哪些 LLM 槽位（`llm_slots()`），用户给每个槽位挑一个 provider + model。`PUT /llm/bindings/{pipeline_name}` 整体覆盖该流水线的装载（`provider_id` 为空的槽位视为未装载、不落库）；`GET /llm/bindings` 返回该用户全部装载。
- **就绪判定**：`GET /api/v1/pipelines` 对每条流水线给出 `configured`（所有槽位都已绑定、provider 仍存在且配置合法）；未就绪的流水线 `POST /tasks` 直接 400，前端用这个标志禁用按钮并提示「去设置」。
- **组装时机**：`task_man::start` 的校验与 worker 的执行都走 `ProviderResolver::resolve(db, user_id, pipeline)` → `LlmSlots`（槽位 → `Arc<LlmClient>`），两边看到同一份配置；bench / 测试用 `ProviderResolver::fixed(client)`，所有槽位同一客户端、不查库。

---

## 5. 各角色读写契约矩阵

| 模块 / 角色 | 读哪些表 | 写哪些表 |
| --- | --- | --- |
| **前端阅读器 / 目录 (`api/reader`)** | `novels`, `chapters`, `reading_progress` | `reading_progress` |
| **任务管理 (`api/task_man`)** | `novels`, `translation_jobs` | `translation_jobs` |
| **小说管理 / 删除 (`api/novel`)** | `novels`, `folders`, `series` | `novels`, `chapters`, 删书级联清理 `translation_jobs` / `pipeline_states` / `chapter_sections` / `glossary_entries` / `reading_progress` |
| **旧流水线 (`bootstrap_qa`)** | `novels`, `chapters`, `chapter_sections`, `glossary_entries`, `translation_jobs` | `chapters`, `chapter_sections`, `glossary_entries`, `translation_jobs` |
| **任意新流水线（如 `jsonl_window`）** | `novels`, `chapters`, `glossary_entries(user)`, `pipeline_states` | `chapters`（最终译文）, `translation_jobs`（通用进度）, `pipeline_states`（私有中间态） |
| **设置页 LLM 配置 (`api/llm`)** | `user_llm_providers`, `user_pipeline_bindings` | `user_llm_providers`, `user_pipeline_bindings` |
| **`ProviderResolver`（任务开始校验 / worker 执行共用）** | `user_llm_providers`, `user_pipeline_bindings` | —（只读；内存缓存 `LlmClient`） |
| **评测引擎 (`crates/bench`)** | `novels`, `chapters`, 可选 `chapter_sections` / `glossary_entries` | 独立 `runs/<tag>/bench.db`（不污染生产库） |

---

## 6. 建议的分步迁移路径（零风险落地）

### Step 1：解耦多流水线（1 个小 Migration，不破坏任何现有功能）
1. `translation_jobs` 新增 `pipeline_name`、`progress_total`、`progress_done`、`progress_unit` 4 列；
2. 新建 `pipeline_states` 表及索引；
3. 在 `common` 封装 `PipelineStateStore`（`get_json::<T>` / `put_json::<T>` / `delete_by_novel`）；
4. `api/task_man::detail` 优先读 `job.progress_total / progress_done`（为 0 时回退读 `chapter_sections`）；`api/novel::delete` 增加清理 `pipeline_states`。

### Step 2：认证简化为 JWT + 去掉自助注册（单独 1 个 PR，前后端一起切）
1. `users` 表新增 `token_version`、`is_disabled`；新建 Migration 执行 `DROP TABLE IF EXISTS sessions; DROP TABLE IF EXISTS email_verification_codes;`；
2. `common/config.rs` 去掉 `smtp_*` / `auth_registration_*` / `session_*`，改为 `jwt_secret` + `jwt_ttl_seconds`；
3. `api/auth` 改用 `jsonwebtoken`（HS256）签发与校验，删除注册两条路由与发信代码；
4. `app admin user` 补齐 `list` / `reset-password` / `disable` 子命令；
5. `web` 前端移除注册页入口，切为 JWT 鉴权（若仍走 `HttpOnly` Cookie 携带 JWT，前端甚至几乎零改动！）。

### Step 3：未来冠军流水线定型后（按需）
- 等 Bench 跑出最终冠军流水线，且前端确实需要做“逐段人工校对 / 警告筛选页”时，再把冠军流水线在 `pipeline_states` 中已经稳定的结构物化为正式关系表，并下线旧的 `chapter_sections`。
