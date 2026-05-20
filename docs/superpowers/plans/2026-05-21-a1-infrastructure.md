# Plan A1: 基础设施 — 服务器骨架、配置、数据库、错误处理

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 搭建可运行的 Rust 服务器骨架，包含配置管理、SQLite 数据库连接、统一错误处理、健康检查端点。

**Architecture:** 单进程 axum 服务器，从环境变量加载配置，SQLite 通过 sqlx 连接池管理，错误类型统一转换为 JSON 响应。AppState 通过 axum State 共享。

**Tech Stack:** Rust (edition 2024) + axum 0.8 + tokio 1 + sqlx 0.8 + tower-http 0.6 + serde + tracing + dotenvy

---

## File Structure (本计划涉及的文件)

```text
elab-rs/
  Cargo.toml                    # [修改] 改为 workspace
  server/
    Cargo.toml                  # [创建] server crate 依赖
    src/
      main.rs                   # [创建] 服务器入口
      app.rs                    # [创建] Axum Router 组装
      config.rs                 # [创建] 环境变量配置
      error.rs                  # [创建] 统一错误类型
      state.rs                  # [创建] AppState
      db/
        mod.rs                  # [创建] 数据库连接池初始化
    migrations/
      001_users.sql             # [创建] 用户表
      002_email_verification_codes.sql  # [创建] 验证码表
      003_folders.sql           # [创建] 文件夹表
      004_novels.sql            # [创建] 小说表
      005_chapters_or_pages.sql # [创建] 章节/页表
      006_reading_progress.sql  # [创建] 阅读进度表
      007_translation_glossary.sql     # [创建] 术语表
      008_translation_segments.sql     # [创建] 翻译缓存表
      009_translation_jobs.sql         # [创建] 翻译任务表
      010_audit_logs.sql        # [创建] 审计日志表
  .env.example                  # [创建] 环境变量示例
  .gitignore                    # [修改] 添加 node_modules 等
```

---

### Task 1: 项目结构重组

**Files:**
- Modify: `Cargo.toml`
- Create: `server/Cargo.toml`
- Delete: `src/main.rs`（迁移到 `server/src/main.rs`）

- [ ] **Step 1: 创建 server 目录结构**

```bash
mkdir -p server/src/db server/migrations
```

- [ ] **Step 2: 修改根 Cargo.toml 为 workspace**

将根 `Cargo.toml` 替换为：

```toml
[workspace]
members = ["server"]
resolver = "2"
```

- [ ] **Step 3: 创建 server/Cargo.toml**

```toml
[package]
name = "elab-server"
version = "0.1.0"
edition = "2024"

[dependencies]
# Web framework
axum = { version = "0.8", features = ["macros", "multipart"] }
tokio = { version = "1", features = ["full"] }
tower-http = { version = "0.6", features = ["cors", "fs", "trace", "compression-gzip"] }
tower = "0.5"

# Database
sqlx = { version = "0.8", features = ["runtime-tokio", "sqlite", "migrate"] }

# Serialization
serde = { version = "1", features = ["derive"] }
serde_json = "1"

# Config
dotenvy = "0.15"

# Error handling
thiserror = "2"

# Auth
argon2 = "0.5"
rand = "0.9"

# Utils
uuid = { version = "1", features = ["v7", "serde"] }
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
chrono = { version = "0.4", features = ["serde"] }
sha2 = "0.10"
hex = "0.4"
futures = "0.3"

# HTTP client (for translation API)
reqwest = { version = "0.12", features = ["json"] }

# Email (for verification codes)
lettre = { version = "0.11", features = ["tokio1-rustls-tls", "smtp-transport", "builder"] }

[dev-dependencies]
axum-test = "16"
```

- [ ] **Step 4: 创建 server/src/main.rs 占位**

```rust
fn main() {
    println!("elab-server starting...");
}
```

- [ ] **Step 5: 删除旧的 src/ 目录**

```bash
rm -rf src/
```

- [ ] **Step 6: 验证编译**

```bash
cargo build
```

Expected: `Compiling elab-server v0.1.0 ... Finished`

- [ ] **Step 7: 提交**

```bash
git add Cargo.toml server/
git rm -r --cached src/ 2>/dev/null; true
git commit -m "chore: restructure project as workspace with server crate"
```

---

### Task 2: 配置模块

**Files:**
- Create: `server/src/config.rs`

- [ ] **Step 1: 创建 server/src/config.rs**

```rust
use std::env;

#[derive(Debug, Clone)]
pub struct Config {
    pub app_host: String,
    pub app_port: u16,
    pub app_base_url: String,
    pub database_url: String,
    pub upload_dir: String,
    pub cover_dir: String,
    pub session_secret: String,
    pub session_ttl_seconds: i64,
    pub auth_registration_enabled: bool,
    pub auth_verify_code_ttl_seconds: i64,
    pub auth_verify_code_resend_cooldown_seconds: i64,
    pub auth_verify_code_max_attempts: i32,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_username: String,
    pub smtp_password: String,
    pub smtp_from: String,
    pub smtp_use_starttls: bool,
    pub openai_api_key: String,
    pub openai_base_url: String,
    pub openai_default_model: String,
    pub openai_timeout_seconds: u64,
    pub cache_l1_capacity: usize,
    pub cache_l1_ttl_seconds: u64,
    pub prefetch_segments_ahead: i32,
    pub prefetch_batch_chars: i32,
    pub prefetch_concurrency: i32,
    pub upload_max_mb: u64,
    pub rate_limit_login_per_min: u32,
    pub rate_limit_upload_per_min: u32,
    pub rate_limit_translate_per_min: u32,
}

impl Config {
    pub fn from_env() -> Self {
        Self {
            app_host: env_or("APP_HOST", "0.0.0.0".into()),
            app_port: env_or_parse("APP_PORT", 8080),
            app_base_url: env_or("APP_BASE_URL", "http://localhost:8080".into()),
            database_url: env_or(
                "DATABASE_URL",
                "sqlite:./data/app.db?mode=rwc".into(),
            ),
            upload_dir: env_or("UPLOAD_DIR", "./data/uploads".into()),
            cover_dir: env_or("COVER_DIR", "./data/covers".into()),
            session_secret: env_required("SESSION_SECRET"),
            session_ttl_seconds: env_or_parse("SESSION_TTL_SECONDS", 2_592_000),
            auth_registration_enabled: env_or_parse("AUTH_REGISTRATION_ENABLED", false),
            auth_verify_code_ttl_seconds: env_or_parse(
                "AUTH_VERIFY_CODE_TTL_SECONDS",
                600,
            ),
            auth_verify_code_resend_cooldown_seconds: env_or_parse(
                "AUTH_VERIFY_CODE_RESEND_COOLDOWN_SECONDS",
                60,
            ),
            auth_verify_code_max_attempts: env_or_parse(
                "AUTH_VERIFY_CODE_MAX_ATTEMPTS",
                5,
            ),
            smtp_host: env_or("SMTP_HOST", String::new()),
            smtp_port: env_or_parse("SMTP_PORT", 587),
            smtp_username: env_or("SMTP_USERNAME", String::new()),
            smtp_password: env_or("SMTP_PASSWORD", String::new()),
            smtp_from: env_or("SMTP_FROM", String::new()),
            smtp_use_starttls: env_or_parse("SMTP_USE_STARTTLS", true),
            openai_api_key: env_or("OPENAI_API_KEY", String::new()),
            openai_base_url: env_or(
                "OPENAI_BASE_URL",
                "https://api.openai.com/v1".into(),
            ),
            openai_default_model: env_or("OPENAI_DEFAULT_MODEL", "gpt-4.1-mini".into()),
            openai_timeout_seconds: env_or_parse("OPENAI_TIMEOUT_SECONDS", 20),
            cache_l1_capacity: env_or_parse("CACHE_L1_CAPACITY", 2000),
            cache_l1_ttl_seconds: env_or_parse("CACHE_L1_TTL_SECONDS", 86400),
            prefetch_segments_ahead: env_or_parse("PREFETCH_SEGMENTS_AHEAD", 3),
            prefetch_batch_chars: env_or_parse("PREFETCH_BATCH_CHARS", 1200),
            prefetch_concurrency: env_or_parse("PREFETCH_CONCURRENCY", 2),
            upload_max_mb: env_or_parse("UPLOAD_MAX_MB", 50),
            rate_limit_login_per_min: env_or_parse("RATE_LIMIT_LOGIN_PER_MIN", 10),
            rate_limit_upload_per_min: env_or_parse("RATE_LIMIT_UPLOAD_PER_MIN", 20),
            rate_limit_translate_per_min: env_or_parse(
                "RATE_LIMIT_TRANSLATE_PER_MIN",
                60,
            ),
        }
    }
}

fn env_or(key: &str, default: String) -> String {
    env::var(key).unwrap_or(default)
}

fn env_required(key: &str) -> String {
    env::var(key).unwrap_or_else(|_| panic!("{} is required", key))
}

fn env_or_parse<T: std::str::FromStr>(key: &str, default: T) -> T {
    env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}
```

- [ ] **Step 2: 验证编译**

在 `server/src/main.rs` 中临时添加：

```rust
mod config;

fn main() {
    dotenvy::dotenv().ok();
    let cfg = config::Config::from_env();
    println!("Config loaded: {:?}:{}", cfg.app_host, cfg.app_port);
}
```

```bash
SESSION_SECRET=test-secret cargo build
```

Expected: 编译成功

- [ ] **Step 3: 提交**

```bash
git add server/src/config.rs
git commit -m "feat: add configuration module with env variable loading"
```

---

### Task 3: 统一错误类型

**Files:**
- Create: `server/src/error.rs`

- [ ] **Step 1: 创建 server/src/error.rs**

```rust
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("bad request: {0}")]
    BadRequest(String),

    #[error("unauthorized")]
    Unauthorized,

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("internal server error")]
    Internal(#[from] anyhow::Error),

    #[error("database error")]
    Database(#[from] sqlx::Error),

    #[error("io error")]
    Io(#[from] std::io::Error),
}

/// API 统一响应结构
pub struct ApiResponse<T: serde::Serialize> {
    pub code: i32,
    pub message: String,
    pub data: Option<T>,
}

impl<T: serde::Serialize> axum::response::IntoResponse for ApiResponse<T> {
    fn into_response(self) -> Response {
        let body = json!({
            "code": self.code,
            "message": self.message,
            "data": self.data,
        });
        (StatusCode::OK, axum::Json(body)).into_response()
    }
}

impl ApiResponse<()> {
    pub fn success() -> Response {
        Self {
            code: 0,
            message: "ok".into(),
            data: Some(()),
        }
        .into_response()
    }

    pub fn success_with<T: serde::Serialize>(data: T) -> Response {
        ApiResponse {
            code: 0,
            message: "ok".into(),
            data: Some(data),
        }
        .into_response()
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code, message) = match &self {
            AppError::BadRequest(msg) => (StatusCode::BAD_REQUEST, 40000, msg.clone()),
            AppError::Unauthorized => (StatusCode::UNAUTHORIZED, 40100, "unauthorized".into()),
            AppError::Forbidden(msg) => (StatusCode::FORBIDDEN, 40300, msg.clone()),
            AppError::NotFound(msg) => (StatusCode::NOT_FOUND, 40400, msg.clone()),
            AppError::Conflict(msg) => (StatusCode::CONFLICT, 40900, msg.clone()),
            AppError::Internal(e) => {
                tracing::error!("internal error: {:?}", e);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    50000,
                    "internal_server_error".into(),
                )
            }
            AppError::Database(e) => {
                tracing::error!("database error: {:?}", e);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    50001,
                    "database_error".into(),
                )
            }
            AppError::Io(e) => {
                tracing::error!("io error: {:?}", e);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    50002,
                    "io_error".into(),
                )
            }
        };

        let body = json!({
            "code": code,
            "message": message,
            "data": null,
        });

        (status, axum::Json(body)).into_response()
    }
}

pub type AppResult<T> = Result<T, AppError>;
```

- [ ] **Step 2: 添加 anyhow 依赖**

在 `server/Cargo.toml` 的 `[dependencies]` 中添加：

```toml
anyhow = "1"
```

- [ ] **Step 3: 验证编译**

在 `server/src/main.rs` 中添加 `mod error;`，然后：

```bash
SESSION_SECRET=test-secret cargo build
```

- [ ] **Step 4: 提交**

```bash
git add server/src/error.rs server/Cargo.toml
git commit -m "feat: add unified error types and API response structure"
```

---

### Task 4: 数据库迁移文件

**Files:**
- Create: `server/migrations/001_users.sql` ~ `010_audit_logs.sql`

- [ ] **Step 1: 创建所有迁移文件**

`server/migrations/001_users.sql`:

```sql
CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    email TEXT UNIQUE NOT NULL,
    password_hash TEXT NOT NULL,
    email_verified_at INTEGER,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
```

`server/migrations/002_email_verification_codes.sql`:

```sql
CREATE TABLE IF NOT EXISTS email_verification_codes (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL,
    code_hash TEXT NOT NULL,
    purpose TEXT NOT NULL DEFAULT 'register',
    expires_at INTEGER NOT NULL,
    used_at INTEGER,
    attempt_count INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_ev_codes_email_purpose
    ON email_verification_codes(email, purpose, created_at DESC);
```

`server/migrations/003_folders.sql`:

```sql
CREATE TABLE IF NOT EXISTS folders (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_folders_user_id
    ON folders(user_id);
```

`server/migrations/004_novels.sql`:

```sql
CREATE TABLE IF NOT EXISTS novels (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    author TEXT,
    format TEXT NOT NULL CHECK (format IN ('epub', 'pdf')),
    source_filename TEXT NOT NULL,
    storage_path TEXT NOT NULL,
    cover_path TEXT,
    filesize_bytes INTEGER NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_novels_user_created
    ON novels(user_id, created_at DESC);
```

`server/migrations/005_chapters_or_pages.sql`:

```sql
CREATE TABLE IF NOT EXISTS chapters_or_pages (
    id TEXT PRIMARY KEY,
    novel_id TEXT NOT NULL REFERENCES novels(id) ON DELETE CASCADE,
    idx INTEGER NOT NULL,
    title TEXT,
    source_text TEXT NOT NULL,
    source_text_hash TEXT NOT NULL,
    char_count INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chapters_novel_idx
    ON chapters_or_pages(novel_id, idx);
```

`server/migrations/006_reading_progress.sql`:

```sql
CREATE TABLE IF NOT EXISTS reading_progress (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    novel_id TEXT NOT NULL REFERENCES novels(id) ON DELETE CASCADE,
    chapter_or_page_idx INTEGER NOT NULL DEFAULT 0,
    offset_in_segment INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(user_id, novel_id)
);
```

`server/migrations/007_translation_glossary.sql`:

```sql
CREATE TABLE IF NOT EXISTS translation_glossary (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    novel_id TEXT REFERENCES novels(id) ON DELETE CASCADE,
    source_term TEXT NOT NULL,
    target_term TEXT NOT NULL,
    term_type TEXT NOT NULL DEFAULT 'term' CHECK (term_type IN ('person', 'place', 'term', 'alias')),
    note TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
```

`server/migrations/008_translation_segments.sql`:

```sql
CREATE TABLE IF NOT EXISTS translation_segments (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    chapter_or_page_id TEXT NOT NULL,
    range_start INTEGER NOT NULL,
    range_end INTEGER NOT NULL,
    direction TEXT NOT NULL DEFAULT 'src->dst',
    model_provider TEXT NOT NULL,
    model_name TEXT NOT NULL,
    prompt_version INTEGER NOT NULL DEFAULT 1,
    glossary_version INTEGER NOT NULL DEFAULT 1,
    source_text_hash TEXT NOT NULL,
    translated_text TEXT NOT NULL,
    cache_key TEXT UNIQUE NOT NULL,
    status TEXT NOT NULL DEFAULT 'ready' CHECK (status IN ('ready', 'invalidated')),
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_translation_cache_key
    ON translation_segments(cache_key);
```

`server/migrations/009_translation_jobs.sql`:

```sql
CREATE TABLE IF NOT EXISTS translation_jobs (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    start_idx INTEGER NOT NULL,
    end_idx INTEGER NOT NULL,
    batch_chars INTEGER NOT NULL DEFAULT 1200,
    concurrency INTEGER NOT NULL DEFAULT 2,
    status TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'running', 'done', 'failed', 'cancelled')),
    progress REAL NOT NULL DEFAULT 0.0,
    error_message TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_jobs_user_status
    ON translation_jobs(user_id, status, created_at DESC);
```

`server/migrations/010_audit_logs.sql`:

```sql
CREATE TABLE IF NOT EXISTS audit_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT,
    action TEXT NOT NULL,
    resource_id TEXT,
    ip TEXT,
    user_agent TEXT,
    result TEXT NOT NULL CHECK (result IN ('success', 'fail')),
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_audit_user_action
    ON audit_logs(user_id, action, created_at DESC);
```

- [ ] **Step 2: 提交**

```bash
git add server/migrations/
git commit -m "feat: add all database migration files for v1 schema"
```

---

### Task 5: 数据库连接池

**Files:**
- Create: `server/src/db/mod.rs`

- [ ] **Step 1: 创建 server/src/db/mod.rs**

```rust
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteJournalMode, SqliteSynchronous};
use sqlx::SqlitePool;
use std::str::FromStr;

pub async fn init_pool(database_url: &str) -> Result<SqlitePool, sqlx::Error> {
    let options = SqliteConnectOptions::from_str(database_url)?
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?;

    // Run migrations
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await?;

    tracing::info!("database initialized and migrations applied");
    Ok(pool)
}
```

- [ ] **Step 2: 创建 .env.example**

```env
APP_HOST=0.0.0.0
APP_PORT=8080
APP_BASE_URL=http://localhost:8080

DATABASE_URL=sqlite:./data/app.db?mode=rwc
UPLOAD_DIR=./data/uploads
COVER_DIR=./data/covers

SESSION_SECRET=replace-me-with-a-secure-random-string
SESSION_TTL_SECONDS=2592000

AUTH_REGISTRATION_ENABLED=false
AUTH_VERIFY_CODE_TTL_SECONDS=600
AUTH_VERIFY_CODE_RESEND_COOLDOWN_SECONDS=60
AUTH_VERIFY_CODE_MAX_ATTEMPTS=5

SMTP_HOST=smtp.example.com
SMTP_PORT=587
SMTP_USERNAME=mailer@example.com
SMTP_PASSWORD=replace_me
SMTP_FROM="Novel Reader <mailer@example.com>"
SMTP_USE_STARTTLS=true

OPENAI_API_KEY=sk-xxx
OPENAI_BASE_URL=https://api.openai.com/v1
OPENAI_DEFAULT_MODEL=gpt-4.1-mini
OPENAI_TIMEOUT_SECONDS=20

CACHE_L1_CAPACITY=2000
CACHE_L1_TTL_SECONDS=86400

PREFETCH_SEGMENTS_AHEAD=3
PREFETCH_BATCH_CHARS=1200
PREFETCH_CONCURRENCY=2

UPLOAD_MAX_MB=50
RATE_LIMIT_LOGIN_PER_MIN=10
RATE_LIMIT_UPLOAD_PER_MIN=20
RATE_LIMIT_TRANSLATE_PER_MIN=60
```

- [ ] **Step 3: 更新 .gitignore**

```
/target
**/target/
.env
node_modules/
web/dist/
data/
*.db
*.db-shm
*.db-wal
.DS_Store
```

- [ ] **Step 4: 提交**

```bash
git add server/src/db/ .env.example .gitignore
git commit -m "feat: add database connection pool with SQLite and WAL mode"
```

---

### Task 6: AppState 与应用骨架

**Files:**
- Create: `server/src/state.rs`
- Create: `server/src/app.rs`

- [ ] **Step 1: 创建 server/src/state.rs**

```rust
use crate::config::Config;
use sqlx::SqlitePool;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub config: Arc<Config>,
}

impl AppState {
    pub fn new(pool: SqlitePool, config: Config) -> Self {
        Self {
            pool,
            config: Arc::new(config),
        }
    }
}
```

- [ ] **Step 2: 创建 server/src/app.rs**

```rust
use axum::Router;
use axum::routing::get;
use crate::state::AppState;

mod health {
    use axum::extract::State;
    use axum::response::Response;
    use crate::error::ApiResponse;
    use crate::state::AppState;
    use serde_json::json;

    pub async fn health_check(State(_state): State<AppState>) -> Response {
        ApiResponse::success_with(json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
        }))
    }
}

pub fn build_router(state: AppState) -> Router {
    let api_v1 = Router::new()
        .route("/health", get(health::health_check))
        .with_state(state.clone());

    Router::new()
        .nest("/api/v1", api_v1)
        .with_state(state)
}
```

- [ ] **Step 3: 更新 server/src/main.rs**

```rust
mod app;
mod config;
mod db;
mod error;
mod state;

use state::AppState;

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    // Init tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "elab_server=debug,tower_http=debug".into()),
        )
        .init();

    // Load config
    let cfg = config::Config::from_env();
    tracing::info!("config loaded");

    // Ensure data directories exist
    std::fs::create_dir_all(&cfg.upload_dir).expect("failed to create upload dir");
    std::fs::create_dir_all(&cfg.cover_dir).expect("failed to create cover dir");

    // Init database
    let pool = db::init_pool(&cfg.database_url)
        .await
        .expect("failed to initialize database");

    let state = AppState::new(pool, cfg.clone());

    // Build router
    let router = app::build_router(state);

    // Start server
    let addr = format!("{}:{}", cfg.app_host, cfg.app_port);
    let listener = tokio::net::TcpListener::bind(&addr).await.unwrap();
    tracing::info!("server listening on {}", addr);

    axum::serve(listener, router).await.unwrap();
}
```

- [ ] **Step 4: 验证编译与运行**

```bash
SESSION_SECRET=test-secret cargo build
```

Expected: 编译成功

- [ ] **Step 5: 测试健康检查**

在一个终端启动服务：

```bash
SESSION_SECRET=test-secret cargo run
```

在另一个终端测试：

```bash
curl http://localhost:8080/api/v1/health
```

Expected:
```json
{"code":0,"message":"ok","data":{"status":"ok","version":"0.1.0"}}
```

- [ ] **Step 6: 提交**

```bash
git add server/src/
git commit -m "feat: add axum server skeleton with AppState, router, and health check"
```

---

### Task 7: 健康检查测试

**Files:**
- Create: `server/tests/health_test.rs`

- [ ] **Step 1: 创建测试文件**

```rust
use axum_test::TestServer;
use elab_server::app::build_router;
use elab_server::config::Config;
use elab_server::state::AppState;

async fn setup_test_server() -> TestServer {
    // Use in-memory SQLite for tests
    let pool = sqlx::SqlitePool::connect("sqlite::memory:")
        .await
        .expect("failed to connect to test db");

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("failed to run migrations");

    let mut config = Config::from_env();
    // Override for test
    std::env::set_var("SESSION_SECRET", "test-secret-for-testing");
    let config = Config::from_env();

    let state = AppState::new(pool, config);
    let router = build_router(state);

    TestServer::new(router).expect("failed to create test server")
}

#[tokio::test]
async fn test_health_check() {
    let server = setup_test_server().await;

    let response = server.get("/api/v1/health").await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["code"], 0);
    assert_eq!(body["message"], "ok");
    assert_eq!(body["data"]["status"], "ok");
}
```

注意：测试需要 `SESSION_SECRET` 环境变量。在运行测试前设置：

```bash
export SESSION_SECRET=test-secret
```

- [ ] **Step 2: 确保测试入口正确**

需要将 `app`、`config`、`state`、`error`、`db` 模块声明为 `pub` 以便测试可以访问。更新 `server/src/main.rs` 中的模块声明：

```rust
pub mod app;
pub mod config;
pub mod db;
pub mod error;
pub mod state;
```

同时 `app.rs` 中的 `health` 模块和 `build_router` 也需要 `pub`：

```rust
pub fn build_router(state: AppState) -> Router {
    // ...same as before
}
```

`state.rs` 中的 `AppState` 已经是 `pub`。

`error.rs` 中的 `ApiResponse` 和 `AppError` 已经是 `pub`。

- [ ] **Step 3: 运行测试**

```bash
cd server && SESSION_SECRET=test-secret cargo test --test health_test
```

Expected: `test test_health_check ... ok`

- [ ] **Step 4: 提交**

```bash
git add server/tests/ server/src/main.rs server/src/app.rs
git commit -m "test: add health check endpoint integration test"
```

---

### Task 8: 审计日志工具

**Files:**
- Create: `server/src/audit.rs`

- [ ] **Step 1: 创建 server/src/audit.rs**

```rust
use sqlx::SqlitePool;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub user_id: Option<String>,
    pub action: String,
    pub resource_id: Option<String>,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
    pub result: String,
}

pub async fn log_audit(pool: &SqlitePool, entry: AuditEntry) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_logs (user_id, action, resource_id, ip, user_agent, result, created_at)
         VALUES (?, ?, ?, ?, ?, ?, unixepoch())",
    )
    .bind(&entry.user_id)
    .bind(&entry.action)
    .bind(&entry.resource_id)
    .bind(&entry.ip)
    .bind(&entry.user_agent)
    .bind(&entry.result)
    .execute(pool)
    .await?;
    Ok(())
}
```

- [ ] **Step 2: 在 main.rs 中添加模块声明**

```rust
pub mod audit;
```

- [ ] **Step 3: 提交**

```bash
git add server/src/audit.rs server/src/main.rs
git commit -m "feat: add audit logging utility"
```

---

## Self-Review 检查

1. **Spec 覆盖**: 设计文档 §2.2 的单服务架构 ✓，§10.2 的配置项 ✓，§10.3 的健康检查 ✓，§4 的数据模型迁移 ✓
2. **Placeholder 扫描**: 无 TBD/TODO，所有代码完整 ✓
3. **类型一致性**: `AppState` 在所有模块中使用一致 ✓，`AppError` 和 `ApiResponse` 定义明确 ✓
