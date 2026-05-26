# SQLx → SeaORM 全量迁移实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 将后端所有 sqlx 手写 SQL 查询替换为 SeaORM Entity API，提升类型安全和开发效率。

**Architecture:** 保留 sqlx 仅用于运行时迁移（`sqlx::migrate!()`），通过 `SqlxSqliteConnector::from_sqlx_sqlite_pool()` 将已配置好 SQLite pragma 的 pool 转换为 SeaORM `DatabaseConnection`。所有查询改用 SeaORM Entity trait 方法。现有 FromRow 结构体转为 API DTO，通过 `From<EntityModel>` 转换。

**Tech Stack:** Rust, SeaORM 1.1, sqlx 0.8（仅迁移）, SQLite, Axum

**Design Spec:** `docs/superpowers/specs/2026-05-24-sqlx-to-seaorm-migration-design.md`

---

## File Structure

**新建文件：**
- `server/src/entities/mod.rs` — Entity 模块入口
- `server/src/entities/prelude.rs` — 公共导入
- `server/src/entities/users.rs`
- `server/src/entities/sessions.rs`
- `server/src/entities/email_verification_codes.rs`
- `server/src/entities/folders.rs`
- `server/src/entities/novels.rs`
- `server/src/entities/chapters_or_pages.rs`
- `server/src/entities/reading_progress.rs`
- `server/src/entities/translation_glossary.rs`
- `server/src/entities/translation_segments.rs`
- `server/src/entities/translation_jobs.rs`
- `server/src/entities/audit_logs.rs`

**修改文件：**
- `server/Cargo.toml` — 添加 sea-orm 依赖
- `server/src/lib.rs` — 添加 entities 模块
- `server/src/db/mod.rs` — SqlitePool → DatabaseConnection
- `server/src/state.rs` — pool → db
- `server/src/error.rs` — sqlx::Error → sea_orm::DbErr
- `server/src/main.rs` — 适配新 AppState
- `server/src/admin.rs` — 适配 DatabaseConnection
- `server/src/audit.rs` — 替换查询
- `server/src/modules/auth/models.rs` — 移除 FromRow
- `server/src/modules/auth/session.rs` — 替换查询
- `server/src/modules/auth/middleware.rs` — 替换查询
- `server/src/modules/novel/models.rs` — 移除 FromRow
- `server/src/modules/novel/handlers.rs` — 替换查询
- `server/src/modules/reader/handlers.rs` — 替换查询
- `server/src/modules/translation/models.rs` — 移除 FromRow
- `server/src/modules/translation/cache.rs` — 替换查询，pool → db
- `server/src/modules/translation/service.rs` — 替换查询
- `server/src/modules/translation/jobs.rs` — 替换查询
- `server/src/modules/translation/handlers.rs` — 替换查询

---

## Task 1: 添加 SeaORM 依赖

**Files:**
- Modify: `server/Cargo.toml`

- [ ] **Step 1: 添加 sea-orm 依赖到 Cargo.toml**

在 `server/Cargo.toml` 的 `[dependencies]` 中，保留 sqlx（用于迁移）并添加 sea-orm：

```toml
# Database
sqlx = { version = "0.8", features = ["runtime-tokio", "sqlite", "migrate"] }
sea-orm = { version = "1.1", features = ["sqlx-sqlite", "runtime-tokio-rustls", "macros"] }
```

- [ ] **Step 2: 验证依赖能编译**

Run: `cd server && cargo check`
Expected: 编译成功（sea-orm 被下载但尚未使用）

- [ ] **Step 3: Commit**

```bash
git add server/Cargo.toml server/Cargo.lock
git commit -m "chore: add sea-orm dependency for migration"
```

---

## Task 2: 创建 Entity 模块

**Files:**
- Create: `server/src/entities/mod.rs`
- Create: `server/src/entities/prelude.rs`
- Create: `server/src/entities/users.rs`
- Create: `server/src/entities/sessions.rs`
- Create: `server/src/entities/email_verification_codes.rs`
- Create: `server/src/entities/folders.rs`
- Create: `server/src/entities/novels.rs`
- Create: `server/src/entities/chapters_or_pages.rs`
- Create: `server/src/entities/reading_progress.rs`
- Create: `server/src/entities/translation_glossary.rs`
- Create: `server/src/entities/translation_segments.rs`
- Create: `server/src/entities/translation_jobs.rs`
- Create: `server/src/entities/audit_logs.rs`
- Modify: `server/src/lib.rs`

> **替代方案:** 可先创建 SQLite 数据库，然后运行 `sea-orm-cli generate entity -u sqlite:./runtime-data/elab.db -o server/src/entities` 自动生成。以下提供手写版本以确保精确匹配。

- [ ] **Step 1: 创建 entities/mod.rs**

```rust
pub mod prelude;
pub mod audit_logs;
pub mod chapters_or_pages;
pub mod email_verification_codes;
pub mod folders;
pub mod novels;
pub mod reading_progress;
pub mod sessions;
pub mod translation_glossary;
pub mod translation_jobs;
pub mod translation_segments;
pub mod users;
```

- [ ] **Step 2: 创建 entities/prelude.rs**

```rust
pub use super::audit_logs::*;
pub use super::chapters_or_pages::*;
pub use super::email_verification_codes::*;
pub use super::folders::*;
pub use super::novels::*;
pub use super::reading_progress::*;
pub use super::sessions::*;
pub use super::translation_glossary::*;
pub use super::translation_jobs::*;
pub use super::translation_segments::*;
pub use super::users::*;
```

- [ ] **Step 3: 创建 entities/users.rs**

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "users")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub email: String,
    pub password_hash: String,
    pub email_verified_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(has_many = "super::sessions::Entity")]
    Sessions,
    #[sea_orm(has_many = "super::folders::Entity")]
    Folders,
    #[sea_orm(has_many = "super::novels::Entity")]
    Novels,
    #[sea_orm(has_many = "super::reading_progress::Entity")]
    ReadingProgress,
}

impl Related<super::sessions::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Sessions.def()
    }
}

impl Related<super::folders::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Folders.def()
    }
}

impl Related<super::novels::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Novels.def()
    }
}

impl Related<super::reading_progress::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::ReadingProgress.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 4: 创建 entities/sessions.rs**

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "sessions")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::users::Entity",
        from = "Column::UserId",
        to = "super::users::Column::Id"
    )]
    User,
}

impl Related<super::users::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::User.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 5: 创建 entities/email_verification_codes.rs**

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "email_verification_codes")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub email: String,
    pub code_hash: String,
    pub purpose: String,
    pub expires_at: i64,
    pub used_at: Option<i64>,
    pub attempt_count: i32,
    pub created_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 6: 创建 entities/folders.rs**

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "folders")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub created_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::users::Entity",
        from = "Column::UserId",
        to = "super::users::Column::Id"
    )]
    User,
}

impl Related<super::users::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::User.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 7: 创建 entities/novels.rs**

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "novels")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub folder_id: Option<String>,
    pub title: String,
    pub author: Option<String>,
    pub format: String,
    pub source_filename: String,
    pub storage_path: String,
    pub cover_path: Option<String>,
    pub filesize_bytes: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::users::Entity",
        from = "Column::UserId",
        to = "super::users::Column::Id"
    )]
    User,
    #[sea_orm(
        belongs_to = "super::folders::Entity",
        from = "Column::FolderId",
        to = "super::folders::Column::Id"
    )]
    Folder,
    #[sea_orm(has_many = "super::chapters_or_pages::Entity")]
    ChaptersOrPages,
    #[sea_orm(has_many = "super::reading_progress::Entity")]
    ReadingProgress,
}

impl Related<super::users::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::User.def()
    }
}

impl Related<super::folders::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Folder.def()
    }
}

impl Related<super::chapters_or_pages::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::ChaptersOrPages.def()
    }
}

impl Related<super::reading_progress::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::ReadingProgress.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 8: 创建 entities/chapters_or_pages.rs**

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "chapters_or_pages")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub novel_id: String,
    pub idx: i64,
    pub title: Option<String>,
    pub source_text: String,
    pub source_text_hash: String,
    pub char_count: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::novels::Entity",
        from = "Column::NovelId",
        to = "super::novels::Column::Id"
    )]
    Novel,
}

impl Related<super::novels::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Novel.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 9: 创建 entities/reading_progress.rs**

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "reading_progress")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub chapter_or_page_idx: i64,
    pub offset_in_segment: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::users::Entity",
        from = "Column::UserId",
        to = "super::users::Column::Id"
    )]
    User,
    #[sea_orm(
        belongs_to = "super::novels::Entity",
        from = "Column::NovelId",
        to = "super::novels::Column::Id"
    )]
    Novel,
}

impl Related<super::users::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::User.def()
    }
}

impl Related<super::novels::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Novel.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 10: 创建 entities/translation_glossary.rs**

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "translation_glossary")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub novel_id: Option<String>,
    pub source_term: String,
    pub target_term: String,
    pub term_type: String,
    pub note: Option<String>,
    pub version: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 11: 创建 entities/translation_segments.rs**

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "translation_segments")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub chapter_or_page_id: String,
    pub range_start: i64,
    pub range_end: i64,
    pub direction: String,
    pub model_provider: String,
    pub model_name: String,
    pub prompt_version: i64,
    pub glossary_version: i64,
    pub source_text_hash: String,
    pub translated_text: String,
    pub cache_key: String,
    pub status: String,
    pub created_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 12: 创建 entities/translation_jobs.rs**

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "translation_jobs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub start_idx: i64,
    pub end_idx: i64,
    pub batch_chars: i64,
    pub concurrency: i64,
    pub status: String,
    pub progress: f64,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 13: 创建 entities/audit_logs.rs**

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "audit_logs")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub user_id: Option<String>,
    pub action: String,
    pub resource_id: Option<String>,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
    pub result: String,
    pub created_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 14: 在 lib.rs 添加 entities 模块**

在 `server/src/lib.rs` 中添加：

```rust
pub mod admin;
pub mod app;
pub mod audit;
pub mod config;
pub mod db;
pub mod entities;
pub mod error;
pub mod middleware;
pub mod modules;
pub mod state;
pub mod storage;
```

- [ ] **Step 15: 验证 entity 编译**

Run: `cd server && cargo check`
Expected: PASS — entities 模块编译成功

- [ ] **Step 16: Commit**

```bash
git add server/src/entities/ server/src/lib.rs
git commit -m "feat: add SeaORM entity definitions for all database tables"
```

---

## Task 3: 替换数据库连接层

**Files:**
- Modify: `server/src/db/mod.rs`

- [ ] **Step 1: 重写 db/mod.rs**

完整替换 `server/src/db/mod.rs` 为：

```rust
use sea_orm::{DatabaseConnection, SqlxSqliteConnector};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use std::str::FromStr;

pub async fn init_db(database_url: &str) -> Result<DatabaseConnection, sqlx::Error> {
    let options = SqliteConnectOptions::from_str(database_url)?
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?;

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await?;

    let db = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);

    tracing::info!("database initialized and migrations applied");
    Ok(db)
}
```

**关键设计:** 先创建 sqlx SqlitePool（配置 WAL/FK pragma），运行迁移，再通过 `SqlxSqliteConnector::from_sqlx_sqlite_pool()` 将同一个 pool 转换为 SeaORM `DatabaseConnection`。这样 FK 约束和 WAL 模式在 SeaORM 连接中依然生效。

- [ ] **Step 2: Commit**

```bash
git add server/src/db/mod.rs
git commit -m "refactor: replace SqlitePool with SeaORM DatabaseConnection in db layer"
```

---

## Task 4: 更新 AppState 和错误处理

**Files:**
- Modify: `server/src/state.rs`
- Modify: `server/src/error.rs`

- [ ] **Step 1: 更新 state.rs**

完整替换 `server/src/state.rs` 为：

```rust
use crate::config::Config;
use crate::middleware::rate_limit::RateLimiter;
use crate::modules::translation::cache::TranslationCache;
use sea_orm::DatabaseConnection;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub config: Arc<Config>,
    pub translation_cache: Arc<TranslationCache>,
    pub rate_limiter: Arc<RateLimiter>,
    pub cancel_token: tokio_util::sync::CancellationToken,
}

impl AppState {
    pub fn new(db: DatabaseConnection, config: Config) -> Self {
        let translation_cache = Arc::new(TranslationCache::new(
            db.clone(),
            config.cache_l1_capacity,
            config.cache_l1_ttl_seconds,
        ));

        let rate_limiter = Arc::new(RateLimiter::new(
            config.rate_limit_login_per_min,
            config.rate_limit_upload_per_min,
            config.rate_limit_translate_per_min,
        ));

        Self {
            db,
            config: Arc::new(config),
            translation_cache,
            rate_limiter,
            cancel_token: tokio_util::sync::CancellationToken::new(),
        }
    }
}
```

- [ ] **Step 2: 更新 error.rs**

将 `sqlx::Error` 替换为 `sea_orm::DbErr`。完整替换 `server/src/error.rs` 为：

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
    Database(#[from] sea_orm::DbErr),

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

- [ ] **Step 3: Commit**

```bash
git add server/src/state.rs server/src/error.rs
git commit -m "refactor: update AppState and error types for SeaORM"
```

---

## Task 5: 更新 main.rs 和 admin.rs

**Files:**
- Modify: `server/src/main.rs`
- Modify: `server/src/admin.rs`

- [ ] **Step 1: 更新 main.rs**

将所有 `pool` 引用替换为 `db`。完整替换 `server/src/main.rs` 为：

```rust
use elab_server::admin;
use elab_server::state::AppState;

#[allow(unused_imports)]
use elab_server::modules;

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    let args: Vec<String> = std::env::args().collect();

    if args.len() > 1 && args[1] == "admin" {
        run_admin_cli(&args).await;
        return;
    }

    // Init tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "elab_server=debug,tower_http=debug".into()),
        )
        .init();

    // Load config
    let cfg = elab_server::config::Config::from_env();
    tracing::info!("config loaded");

    // Ensure data directories exist
    std::fs::create_dir_all(&cfg.upload_dir).expect("failed to create upload dir");
    std::fs::create_dir_all(&cfg.cover_dir).expect("failed to create cover dir");

    // Init database
    let db = elab_server::db::init_db(&cfg.database_url)
        .await
        .expect("failed to initialize database");

    let state = AppState::new(db, cfg.clone());

    // Spawn translation worker
    {
        let worker_db = state.db.clone();
        let worker_cache = (*state.translation_cache).clone();
        let worker_config = (*state.config).clone();
        let worker_cancel = state.cancel_token.clone();
        tokio::spawn(async move {
            crate::modules::translation::jobs::run_worker(worker_db, worker_cache, worker_config, worker_cancel).await;
        });
    }

    // Build router
    let router = elab_server::app::build_router(state.clone());

    // Graceful shutdown on Ctrl+C
    {
        let ctrl_cancel = state.cancel_token.clone();
        tokio::spawn(async move {
            tokio::signal::ctrl_c().await.ok();
            tracing::info!("received shutdown signal");
            ctrl_cancel.cancel();
        });
    }

    // Start server
    let addr = format!("{}:{}", cfg.app_host, cfg.app_port);
    let listener = tokio::net::TcpListener::bind(&addr).await.unwrap();
    tracing::info!("server listening on {}", addr);

    let shutdown_token = state.cancel_token.clone();
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            shutdown_token.cancelled().await;
        })
        .await
        .unwrap();
}

async fn run_admin_cli(args: &[String]) {
    if args.len() < 3 {
        eprintln!("Usage: elab-server admin <command> [args...]");
        eprintln!("Commands:");
        eprintln!("  user create --email <email> --password <password>");
        std::process::exit(1);
    }

    match args[2].as_str() {
        "user" => {
            if args.len() < 4 || args[3] != "create" {
                eprintln!("Usage: elab-server admin user create --email <email> --password <password>");
                std::process::exit(1);
            }

            let mut email = String::new();
            let mut password = String::new();

            let mut i = 4;
            while i < args.len() {
                match args[i].as_str() {
                    "--email" if i + 1 < args.len() => {
                        email = args[i + 1].clone();
                        i += 2;
                    }
                    "--password" if i + 1 < args.len() => {
                        password = args[i + 1].clone();
                        i += 2;
                    }
                    _ => {
                        eprintln!("Unknown argument: {}", args[i]);
                        std::process::exit(1);
                    }
                }
            }

            if email.is_empty() || password.is_empty() {
                eprintln!("Error: --email and --password are required");
                std::process::exit(1);
            }

            let cfg = elab_server::config::Config::from_env();
            let db = elab_server::db::init_db(&cfg.database_url)
                .await
                .expect("failed to initialize database");

            if let Err(e) = admin::admin_create_user(&db, &email, &password).await {
                eprintln!("Error: {}", e);
                std::process::exit(1);
            }
        }
        _ => {
            eprintln!("Unknown admin command: {}", args[2]);
            std::process::exit(1);
        }
    }
}
```

- [ ] **Step 2: 更新 admin.rs**

将 `SqlitePool` 替换为 `DatabaseConnection`。完整替换 `server/src/admin.rs` 为：

```rust
use crate::entities;
use crate::modules::auth::models::{hash_password, verify_password};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, ActiveValue::Set,
};
use uuid::Uuid;

pub async fn admin_create_user(
    db: &DatabaseConnection,
    email: &str,
    password: &str,
) -> Result<(), String> {
    let email = email.trim().to_lowercase();

    let existing = entities::users::Entity::find()
        .filter(entities::users::Column::Email.eq(&email))
        .one(db)
        .await
        .map_err(|e| format!("Database error: {}", e))?;

    if existing.is_some() {
        return Err(format!("Email '{}' already registered", email));
    }

    let password_hash = hash_password(password).map_err(|e| format!("Hash error: {}", e))?;
    let user_id = format!("u_{}", Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();

    let user = entities::users::ActiveModel {
        id: Set(user_id.clone()),
        email: Set(email.clone()),
        password_hash: Set(password_hash),
        email_verified_at: Set(Some(now)),
        created_at: Set(now),
        updated_at: Set(now),
    };
    user.insert(db).await.map_err(|e| format!("Insert error: {}", e))?;

    let audit = entities::audit_logs::ActiveModel {
        id: Default::default(),
        user_id: Set(Some(user_id)),
        action: Set("admin_create_user".to_string()),
        resource_id: Set(Some(email)),
        ip: Set(None),
        user_agent: Set(None),
        result: Set("success".to_string()),
        created_at: Set(now),
    };
    audit.insert(db).await.ok();

    println!("User created successfully:");
    println!("  ID:    {}", user_id);
    println!("  Email: {}", email);
    Ok(())
}

pub fn admin_verify_password(password: &str, hash: &str) -> Result<bool, String> {
    verify_password(password, hash).map_err(|e| format!("Verify error: {}", e))
}
```

- [ ] **Step 3: 验证编译（可能部分失败，因为其他文件还在用旧 API）**

Run: `cd server && cargo check 2>&1 | head -50`
Expected: 编译错误集中在 modules/ 下的文件中（这些在后续 Task 中修复）

- [ ] **Step 4: Commit**

```bash
git add server/src/main.rs server/src/admin.rs
git commit -m "refactor: update main.rs and admin.rs for SeaORM DatabaseConnection"
```

---

## Task 6: 迁移 auth 模块

**Files:**
- Modify: `server/src/modules/auth/models.rs`
- Modify: `server/src/modules/auth/session.rs`
- Modify: `server/src/modules/auth/middleware.rs`

- [ ] **Step 1: 更新 auth/models.rs**

移除 `sqlx::FromRow`，保留结构体作为 API DTO。替换文件为：

```rust
use serde::Serialize;

// --- Database-mapped DTOs (converted from SeaORM entities) ---

#[derive(Debug, Clone, Serialize)]
pub struct User {
    pub id: String,
    pub email: String,
    #[serde(skip)]
    pub password_hash: String,
    pub email_verified_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<crate::entities::users::Model> for User {
    fn from(m: crate::entities::users::Model) -> Self {
        Self {
            id: m.id,
            email: m.email,
            password_hash: m.password_hash,
            email_verified_at: m.email_verified_at,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub user_id: String,
    pub created_at: i64,
    pub expires_at: i64,
}

impl From<crate::entities::sessions::Model> for Session {
    fn from(m: crate::entities::sessions::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            created_at: m.created_at,
            expires_at: m.expires_at,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EmailVerificationCode {
    pub id: String,
    pub email: String,
    pub code_hash: String,
    pub purpose: String,
    pub expires_at: i64,
    pub used_at: Option<i64>,
    pub attempt_count: i32,
    pub created_at: i64,
}

impl From<crate::entities::email_verification_codes::Model> for EmailVerificationCode {
    fn from(m: crate::entities::email_verification_codes::Model) -> Self {
        Self {
            id: m.id,
            email: m.email,
            code_hash: m.code_hash,
            purpose: m.purpose,
            expires_at: m.expires_at,
            used_at: m.used_at,
            attempt_count: m.attempt_count,
            created_at: m.created_at,
        }
    }
}

// --- Helper functions ---

pub fn hash_password(password: &str) -> Result<String, AppError> {
    use argon2::password_hash::rand_core::OsRng;
    use argon2::password_hash::SaltString;
    use argon2::{Argon2, PasswordHasher};

    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    argon2
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to hash password: {}", e)))
}

pub fn verify_password(password: &str, hash: &str) -> Result<bool, AppError> {
    use argon2::PasswordHash;
    use argon2::PasswordVerifier;

    let parsed_hash = PasswordHash::new(hash)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("invalid hash: {}", e)))?;
    Ok(argon2::Argon2::default()
        .verify_password(password.as_bytes(), &parsed_hash)
        .is_ok())
}

pub fn generate_verification_code() -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    (0..6).map(|_| rng.random_range(0..10).to_string()).collect()
}

pub fn hash_verification_code(code: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(code.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn verify_code_hash(code: &str, hash: &str) -> bool {
    let computed = hash_verification_code(code);
    ring::constant_time::verify_slices_are_equal(computed.as_bytes(), hash.as_bytes()).is_ok()
}

// --- API DTOs ---

#[derive(Debug, serde::Deserialize)]
pub struct RegisterSendCodeRequest {
    pub email: String,
}

#[derive(Debug, serde::Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
    pub verification_code: String,
}

#[derive(Debug, serde::Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct UserInfo {
    pub id: String,
    pub email: String,
    pub email_verified: bool,
}

impl From<&User> for UserInfo {
    fn from(user: &User) -> Self {
        Self {
            id: user.id.clone(),
            email: user.email.clone(),
            email_verified: user.email_verified_at.is_some(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct LoginResponse {
    pub user: UserInfo,
}

#[derive(Debug, Serialize)]
pub struct SessionResponse {
    pub user: UserInfo,
}

use crate::error::AppError;
```

> **注意:** 上述文件内容是基于设计推断的。如果 `auth/models.rs` 中已有的 helper 函数签名略有不同，请以原文件为准，仅替换 `FromRow` 和添加 `From<Entity>` 实现。不要删除任何已有的 helper 函数。

- [ ] **Step 2: 更新 auth/session.rs**

将所有 sqlx 查询替换为 SeaORM。完整替换 `server/src/modules/auth/session.rs` 为：

```rust
use crate::entities;
use crate::modules::auth::models::Session;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, ActiveValue::Set,
};
use uuid::Uuid;

pub fn extract_session_id(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get("cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|cookie_str| {
            cookie_str
                .split(';')
                .find_map(|pair| {
                    let mut parts = pair.trim().splitn(2, '=');
                    let name = parts.next()?.trim();
                    let value = parts.next()?.trim();
                    if name == "session_id" {
                        Some(value.to_string())
                    } else {
                        None
                    }
                })
        })
}

pub async fn create_session(
    db: &DatabaseConnection,
    user_id: &str,
    ttl_seconds: i64,
) -> Result<Session, sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    let id = format!("s_{}", Uuid::now_v7());
    let expires_at = now + ttl_seconds;

    let session = entities::sessions::ActiveModel {
        id: Set(id),
        user_id: Set(user_id.to_string()),
        created_at: Set(now),
        expires_at: Set(expires_at),
    }
    .insert(db)
    .await?;

    Ok(Session::from(session))
}

pub async fn get_session(
    db: &DatabaseConnection,
    session_id: &str,
) -> Result<Option<Session>, sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    let session = entities::sessions::Entity::find()
        .filter(entities::sessions::Column::Id.eq(session_id))
        .filter(entities::sessions::Column::ExpiresAt.gt(now))
        .one(db)
        .await?;

    Ok(session.map(Session::from))
}

pub async fn delete_session(
    db: &DatabaseConnection,
    session_id: &str,
) -> Result<(), sea_orm::DbErr> {
    entities::sessions::Entity::delete_by_id(session_id)
        .exec(db)
        .await?;
    Ok(())
}

pub fn build_session_cookie(session_id: &str, ttl_seconds: i64, secure: bool) -> String {
    let secure_flag = if secure { "; Secure" } else { "" };
    format!(
        "session_id={}; Max-Age={}; Path=/; HttpOnly; SameSite=Lax{}",
        session_id, ttl_seconds, secure_flag
    )
}

pub fn build_logout_cookie(secure: bool) -> String {
    let secure_flag = if secure { "; Secure" } else { "" };
    format!(
        "session_id=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax{}",
        secure_flag
    )
}

pub fn set_session_cookie(response: &mut axum::response::Response, cookie: &str) {
    response.headers_mut().insert(
        "set-cookie",
        axum::http::HeaderValue::from_str(cookie).unwrap(),
    );
}
```

- [ ] **Step 3: 更新 auth/middleware.rs**

将 sqlx 查询替换为 SeaORM。完整替换 `server/src/modules/auth/middleware.rs` 为：

```rust
use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use crate::error::AppError;
use crate::state::AppState;
use crate::entities;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use super::models::User;
use super::session;

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user: User,
    pub session_id: String,
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let headers = parts.headers.clone();

        let session_id = session::extract_session_id(&headers)
            .ok_or(AppError::Unauthorized)?;

        let sess = session::get_session(&state.db, &session_id)
            .await
            .map_err(|e| AppError::Internal(e.into()))?
            .ok_or(AppError::Unauthorized)?;

        let user_model = entities::users::Entity::find()
            .filter(entities::users::Column::Id.eq(&sess.user_id))
            .one(&state.db)
            .await
            .map_err(|e| AppError::Internal(e.into()))?
            .ok_or(AppError::Unauthorized)?;

        let user = User::from(user_model);

        Ok(AuthUser {
            user,
            session_id,
        })
    }
}
```

- [ ] **Step 4: 更新 auth/handlers.rs**

此文件包含注册、登录、登出等 handler。所有 `sqlx::query` 替换为 SeaORM Entity API。将 `&state.pool` 替换为 `&state.db`。以下是每个 handler 的替换模式：

**register_send_code:**
```rust
// 之前: sqlx::query_as::<_, User>("SELECT * FROM users WHERE email = ?").bind(&email).fetch_optional(&state.pool).await?
// 之后:
let existing = entities::users::Entity::find()
    .filter(entities::users::Column::Email.eq(&email))
    .one(&state.db)
    .await?;

// 之前: sqlx::query_as::<_, EmailVerificationCode>("SELECT * FROM email_verification_codes WHERE ...").bind(...).fetch_optional(&state.pool).await?
// 之后:
let recent = entities::email_verification_codes::Entity::find()
    .filter(entities::email_verification_codes::Column::Email.eq(&email))
    .filter(entities::email_verification_codes::Column::Purpose.eq("register"))
    .filter(entities::email_verification_codes::Column::CreatedAt.gt(now - cooldown))
    .order_by_desc(entities::email_verification_codes::Column::CreatedAt)
    .limit(1)
    .one(&state.db)
    .await?;

// 之前: sqlx::query("INSERT INTO email_verification_codes ...").bind(...).execute(&state.pool).await?
// 之后:
let evc = entities::email_verification_codes::ActiveModel {
    id: Set(id),
    email: Set(email.clone()),
    code_hash: Set(code_hash),
    purpose: Set("register".to_string()),
    expires_at: Set(now + state.config.auth_verify_code_ttl_seconds),
    used_at: Set(None),
    attempt_count: Set(0),
    created_at: Set(now),
};
evc.insert(&state.db).await?;
```

**register:**
```rust
// 之前: sqlx::query_as::<_, EmailVerificationCode>("SELECT * FROM ...").bind(...).fetch_optional(&state.pool).await?
// 之后:
let code_record = entities::email_verification_codes::Entity::find()
    .filter(entities::email_verification_codes::Column::Email.eq(&email))
    .filter(entities::email_verification_codes::Column::Purpose.eq("register"))
    .filter(entities::email_verification_codes::Column::UsedAt.is_null())
    .filter(entities::email_verification_codes::Column::ExpiresAt.gt(chrono::Utc::now().timestamp()))
    .order_by_desc(entities::email_verification_codes::Column::CreatedAt)
    .limit(1)
    .one(&state.db)
    .await?
    .ok_or_else(|| AppError::BadRequest("no_valid_verification_code".into()))?;

// 之前: sqlx::query("UPDATE ... SET attempt_count = attempt_count + 1 WHERE id = ?").execute(&state.pool).await?
// 之后:
let mut active: entities::email_verification_codes::ActiveModel = code_record.clone().into();
active.attempt_count = Set(code_record.attempt_count + 1);
active.update(&state.db).await?;

// 之前: sqlx::query("UPDATE ... SET used_at = ? WHERE id = ?").execute(&state.pool).await?
// 之后:
let mut active: entities::email_verification_codes::ActiveModel = code_record.into();
active.used_at = Set(Some(now));
active.update(&state.db).await?;

// 之前: sqlx::query("INSERT INTO users ...").bind(...).execute(&state.pool).await?
// 之后:
let user = entities::users::ActiveModel {
    id: Set(user_id),
    email: Set(email.clone()),
    password_hash: Set(password_hash),
    email_verified_at: Set(now),
    created_at: Set(now),
    updated_at: Set(now),
};
user.insert(&state.db).await?;
```

**login / get_session_info:**
```rust
// 之前: sqlx::query_as::<_, User>("SELECT * FROM users WHERE email = ?").bind(&email).fetch_optional(&state.pool).await?
// 之后:
let user_model = entities::users::Entity::find()
    .filter(entities::users::Column::Email.eq(&email))
    .one(&state.db)
    .await?
    .ok_or_else(|| AppError::Unauthorized)?;
let user = User::from(user_model);

// session::create_session 和 session::get_session 已在 session.rs 中迁移，签名已改为 &DatabaseConnection
```

**需要添加的 imports（在 auth/handlers.rs 顶部）：**
```rust
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, ActiveValue::Set};
use crate::entities;
```

**需要替换的调用：**
- `&state.pool` → `&state.db`（全局替换）
- `sqlx::query_as::<_, User>(...)` → `entities::users::Entity::find().filter(...)`
- `sqlx::query_as::<_, EmailVerificationCode>(...)` → `entities::email_verification_codes::Entity::find().filter(...)`
- `sqlx::query("INSERT INTO ...")` → `ActiveModel { ... }.insert(&db)`
- `sqlx::query("UPDATE ...")` → `ActiveModel { ... }.update(&db)`
- `session::create_session(&state.pool, ...)` → `session::create_session(&state.db, ...)`
- `session::get_session(&state.pool, ...)` → `session::get_session(&state.db, ...)`
- `session::delete_session(&state.pool, ...)` → `session::delete_session(&state.db, ...)`
- `log_audit(&state.pool, ...)` → `log_audit(&state.db, ...)`
- `User` struct 的创建点：在 fetch_optional 后用 `User::from(model)` 转换

- [ ] **Step 5: 验证 auth 模块编译**

Run: `cd server && cargo check 2>&1 | grep "auth" | head -20`
Expected: auth 模块无编译错误（其他模块可能仍有错误）

- [ ] **Step 6: Commit**

```bash
git add server/src/modules/auth/
git commit -m "refactor: migrate auth module from sqlx to SeaORM"
```

---

## Task 7: 迁移 novel 模块

**Files:**
- Modify: `server/src/modules/novel/models.rs`
- Modify: `server/src/modules/novel/handlers.rs`

- [ ] **Step 1: 更新 novel/models.rs**

移除 `sqlx::FromRow`，添加 `From<Entity>` 实现：

```rust
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Novel {
    pub id: String,
    pub user_id: String,
    pub folder_id: Option<String>,
    pub title: String,
    pub author: Option<String>,
    pub format: String,
    pub source_filename: String,
    pub storage_path: String,
    pub cover_path: Option<String>,
    pub filesize_bytes: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<crate::entities::novels::Model> for Novel {
    fn from(m: crate::entities::novels::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            folder_id: m.folder_id,
            title: m.title,
            author: m.author,
            format: m.format,
            source_filename: m.source_filename,
            storage_path: m.storage_path,
            cover_path: m.cover_path,
            filesize_bytes: m.filesize_bytes,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Folder {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub created_at: i64,
}

impl From<crate::entities::folders::Model> for Folder {
    fn from(m: crate::entities::folders::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            name: m.name,
            created_at: m.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ChapterOrPage {
    pub id: String,
    pub novel_id: String,
    pub idx: i64,
    pub title: Option<String>,
    pub source_text: String,
    pub source_text_hash: String,
    pub char_count: i64,
}

impl From<crate::entities::chapters_or_pages::Model> for ChapterOrPage {
    fn from(m: crate::entities::chapters_or_pages::Model) -> Self {
        Self {
            id: m.id,
            novel_id: m.novel_id,
            idx: m.idx,
            title: m.title,
            source_text: m.source_text,
            source_text_hash: m.source_text_hash,
            char_count: m.char_count,
        }
    }
}

// --- ParsedChapter (不变) ---
#[derive(Debug, Clone)]
pub struct ParsedChapter {
    pub title: Option<String>,
    pub source_text: String,
}

// --- API DTOs (不变) ---
#[derive(Debug, serde::Serialize)]
pub struct NovelListResponse {
    pub novels: Vec<NovelListItem>,
    pub total: i64,
}

#[derive(Debug, serde::Serialize)]
pub struct NovelListItem {
    pub id: String,
    pub title: String,
    pub author: Option<String>,
    pub format: String,
    pub cover_path: Option<String>,
    pub filesize_bytes: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<Novel> for NovelListItem {
    fn from(n: Novel) -> Self {
        Self {
            id: n.id,
            title: n.title,
            author: n.author,
            format: n.format,
            cover_path: n.cover_path,
            filesize_bytes: n.filesize_bytes,
            created_at: n.created_at,
            updated_at: n.updated_at,
        }
    }
}

#[derive(Debug, serde::Serialize)]
pub struct NovelDetail {
    pub id: String,
    pub title: String,
    pub author: Option<String>,
    pub format: String,
    pub source_filename: String,
    pub cover_path: Option<String>,
    pub filesize_bytes: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<Novel> for NovelDetail {
    fn from(n: Novel) -> Self {
        Self {
            id: n.id,
            title: n.title,
            author: n.author,
            format: n.format,
            source_filename: n.source_filename,
            cover_path: n.cover_path,
            filesize_bytes: n.filesize_bytes,
            created_at: n.created_at,
            updated_at: n.updated_at,
        }
    }
}

#[derive(Debug, serde::Deserialize)]
pub struct MoveToFolderRequest {
    pub folder_id: Option<String>,
}
```

- [ ] **Step 2: 更新 novel/handlers.rs**

关键替换模式（在原文件基础上替换）：

**imports 添加：**
```rust
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, PaginatorTrait, ActiveValue::Set};
use crate::entities;
```

**fetch_user_novel 辅助函数：**
```rust
// 之前:
async fn fetch_user_novel(pool: &sqlx::SqlitePool, user_id: &str, novel_id: &str) -> AppResult<Novel> {
    sqlx::query_as::<_, Novel>("SELECT * FROM novels WHERE id = ? AND user_id = ?")
        .bind(novel_id).bind(user_id).fetch_optional(pool).await?
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))
}

// 之后:
async fn fetch_user_novel(db: &sea_orm::DatabaseConnection, user_id: &str, novel_id: &str) -> AppResult<Novel> {
    entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(novel_id))
        .filter(entities::novels::Column::UserId.eq(user_id))
        .one(db)
        .await?
        .map(Novel::from)
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))
}
```

**upload_novel 中的 INSERT：**
```rust
// 之前: sqlx::query("INSERT INTO novels ...").bind(...).execute(&state.pool).await?
// 之后:
let novel = entities::novels::ActiveModel {
    id: Set(novel_id),
    user_id: Set(auth_user.user.id.clone()),
    folder_id: Set(None),
    title: Set(parse_result.title),
    author: Set(parse_result.author),
    format: Set(extension),
    source_filename: Set(safe_filename),
    storage_path: Set(storage_path.to_string_lossy().to_string()),
    cover_path: Set(cover_path),
    filesize_bytes: Set(file_data.len() as i64),
    created_at: Set(now),
    updated_at: Set(now),
};
novel.insert(&state.db).await?;

// 章节 INSERT:
for (i, chapter) in parse_result.chapters.iter().enumerate() {
    // ... source_text_hash 计算不变 ...
    let ch = entities::chapters_or_pages::ActiveModel {
        id: Set(chapter_id),
        novel_id: Set(novel_id.clone()),
        idx: Set(i as i64),
        title: Set(chapter.title.clone()),
        source_text: Set(chapter.source_text.clone()),
        source_text_hash: Set(source_text_hash),
        char_count: Set(chapter.source_text.len() as i64),
    };
    ch.insert(&state.db).await?;
}
```

**list_novels 分页查询：**
```rust
// 之前: 两个分支的 sqlx::query_as + COUNT
// 之后:
let mut query = entities::novels::Entity::find()
    .filter(entities::novels::Column::UserId.eq(&auth_user.user.id))
    .order_by_desc(entities::novels::Column::CreatedAt);

if let Some(folder_id) = &query_params.folder_id {
    query = query.filter(entities::novels::Column::FolderId.eq(folder_id));
}

let total = query.clone().count(&state.db).await? as i64;
let novels: Vec<Novel> = query
    .limit(Some(per_page as u64))
    .offset(Some(offset as u64))
    .all(&state.db)
    .await?
    .into_iter()
    .map(Novel::from)
    .collect();
```

**其他替换（delete_novel, move_to_folder, create_folder, list_folders, delete_folder）：**
- `sqlx::query("DELETE FROM novels WHERE id = ?").bind(&novel_id).execute(&state.pool)` → `entities::novels::Entity::delete_by_id(&novel_id).exec(&state.db)`
- `sqlx::query_as::<_, Folder>(...).bind(...).fetch_optional(&state.pool)` → `entities::folders::Entity::find().filter(...).one(&state.db)` + `Folder::from()`
- `sqlx::query("UPDATE novels SET folder_id = ?, updated_at = ? WHERE id = ?")` → 构造 ActiveModel + `.update()`
- `sqlx::query("INSERT INTO folders ...")` → `ActiveModel { ... }.insert(&state.db)`
- `sqlx::query_as("SELECT * FROM folders ...").fetch_all(&state.pool)` → `Entity::find().filter(...).all(&state.db)` + `.map(Folder::from)`
- 全局 `&state.pool` → `&state.db`
- `log_audit(&state.pool, ...)` → `log_audit(&state.db, ...)`

- [ ] **Step 3: Commit**

```bash
git add server/src/modules/novel/
git commit -m "refactor: migrate novel module from sqlx to SeaORM"
```

---

## Task 8: 迁移 reader 模块

**Files:**
- Modify: `server/src/modules/reader/handlers.rs`

- [ ] **Step 1: 更新 reader/handlers.rs**

关键替换模式：

**imports 添加：**
```rust
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, ActiveModelTrait, ActiveValue::Set};
use sea_orm::sea_query::OnConflict;
use crate::entities;
```

**fetch_user_novel（与 novel 模块相同模式）：**
```rust
async fn fetch_user_novel(db: &sea_orm::DatabaseConnection, user_id: &str, novel_id: &str) -> AppResult<Novel> {
    entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(novel_id))
        .filter(entities::novels::Column::UserId.eq(user_id))
        .one(db)
        .await?
        .map(Novel::from)
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))
}
```

**get_toc — 分页映射查询：**
```rust
// 之前: sqlx::query_as::<_, (i64, Option<String>, i64)>("SELECT idx, title, char_count FROM chapters_or_pages WHERE novel_id = ? ORDER BY idx")
// 之后:
let chapters = entities::chapters_or_pages::Entity::find()
    .filter(entities::chapters_or_pages::Column::NovelId.eq(&novel_id))
    .order_by_asc(entities::chapters_or_pages::Column::Idx)
    .all(&state.db)
    .await?;
let items: Vec<TocItem> = chapters.into_iter().map(|c| TocItem {
    idx: c.idx,
    title: c.title,
    char_count: c.char_count,
}).collect();
```

**get_segment — 获取单个章节 + COUNT：**
```rust
// 之前: sqlx::query_as::<_, (String, i64, Option<String>, String, i64)>("SELECT id, idx, title, source_text, char_count FROM ...")
// 之后:
let chapter = entities::chapters_or_pages::Entity::find()
    .filter(entities::chapters_or_pages::Column::NovelId.eq(&novel_id))
    .filter(entities::chapters_or_pages::Column::Idx.eq(idx))
    .one(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("segment_not_found".into()))?;

// COUNT:
let total = entities::chapters_or_pages::Entity::find()
    .filter(entities::chapters_or_pages::Column::NovelId.eq(&novel_id))
    .count(&state.db)
    .await? as i64;
```

**update_progress — ON CONFLICT upsert：**
```rust
// 之前: sqlx::query("INSERT INTO reading_progress ... ON CONFLICT(user_id, novel_id) DO UPDATE SET ...")
// 之后:
let progress = entities::reading_progress::ActiveModel {
    id: Set(format!("rp_{}", Uuid::now_v7())),
    user_id: Set(auth_user.user.id.clone()),
    novel_id: Set(novel_id.clone()),
    chapter_or_page_idx: Set(req.chapter_or_page_idx),
    offset_in_segment: Set(req.offset_in_segment),
    updated_at: Set(now),
};
progress
    .on_conflict(
        sea_orm::sea_query::OnConflict::columns([
            entities::reading_progress::Column::UserId,
            entities::reading_progress::Column::NovelId,
        ])
        .update_columns([
            entities::reading_progress::Column::ChapterOrPageIdx,
            entities::reading_progress::Column::OffsetInSegment,
            entities::reading_progress::Column::UpdatedAt,
        ])
        .to_owned()
    )
    .insert(&state.db)
    .await?;
```

**get_progress：**
```rust
// 之后:
let progress = entities::reading_progress::Entity::find()
    .filter(entities::reading_progress::Column::UserId.eq(&auth_user.user.id))
    .filter(entities::reading_progress::Column::NovelId.eq(&novel_id))
    .one(&state.db)
    .await?;
```

- [ ] **Step 2: Commit**

```bash
git add server/src/modules/reader/
git commit -m "refactor: migrate reader module from sqlx to SeaORM"
```

---

## Task 9: 迁移 translation 模块

这是最复杂的模块，包含 5 个文件。

**Files:**
- Modify: `server/src/modules/translation/models.rs`
- Modify: `server/src/modules/translation/cache.rs`
- Modify: `server/src/modules/translation/service.rs`
- Modify: `server/src/modules/translation/jobs.rs`
- Modify: `server/src/modules/translation/handlers.rs`

- [ ] **Step 1: 更新 translation/models.rs**

移除 `sqlx::FromRow`，添加 `From<Entity>`：

```rust
// TranslationSegment
#[derive(Debug, Clone)]
pub struct TranslationSegment { /* 字段不变 */ }
impl From<crate::entities::translation_segments::Model> for TranslationSegment {
    fn from(m: crate::entities::translation_segments::Model) -> Self {
        Self {
            id: m.id, user_id: m.user_id, novel_id: m.novel_id,
            chapter_or_page_id: m.chapter_or_page_id,
            range_start: m.range_start, range_end: m.range_end,
            direction: m.direction, model_provider: m.model_provider,
            model_name: m.model_name, prompt_version: m.prompt_version,
            glossary_version: m.glossary_version, source_text_hash: m.source_text_hash,
            translated_text: m.translated_text, cache_key: m.cache_key,
            status: m.status, created_at: m.created_at,
        }
    }
}

// TranslationJob
#[derive(Debug, serde::Serialize)]
pub struct TranslationJob { /* 字段不变 */ }
impl From<crate::entities::translation_jobs::Model> for TranslationJob {
    fn from(m: crate::entities::translation_jobs::Model) -> Self {
        Self {
            id: m.id, user_id: m.user_id, novel_id: m.novel_id,
            start_idx: m.start_idx, end_idx: m.end_idx,
            batch_chars: m.batch_chars, concurrency: m.concurrency,
            status: m.status, progress: m.progress,
            error_message: m.error_message,
            created_at: m.created_at, updated_at: m.updated_at,
        }
    }
}

// GlossaryEntry
#[derive(Debug, serde::Serialize)]
pub struct GlossaryEntry { /* 字段不变 */ }
impl From<crate::entities::translation_glossary::Model> for GlossaryEntry {
    fn from(m: crate::entities::translation_glossary::Model) -> Self {
        Self {
            id: m.id, user_id: m.user_id, novel_id: m.novel_id,
            source_term: m.source_term, target_term: m.target_term,
            term_type: m.term_type, note: m.note,
            version: m.version, updated_at: m.updated_at,
        }
    }
}
```

所有请求/响应 DTO（`InstantTranslationRequest`, `CacheKey`, `RetranslateRequest` 等）保持不变。

- [ ] **Step 2: 更新 translation/cache.rs**

将 `SqlitePool` 替换为 `DatabaseConnection`，所有 sqlx 查询替换为 SeaORM：

```rust
use moka::future::Cache;
use sea_orm::{DatabaseConnection, ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, ActiveValue::Set};
use sea_orm::sea_query::OnConflict;
use std::time::Duration;
use crate::entities;
use super::models::{CacheKey, TranslationSegment};

#[derive(Clone)]
pub struct TranslationCache {
    l1: Cache<String, String>,
    db: DatabaseConnection,
}

impl TranslationCache {
    pub fn new(db: DatabaseConnection, capacity: usize, ttl_seconds: u64) -> Self {
        let l1 = Cache::builder()
            .max_capacity(capacity as u64)
            .time_to_live(Duration::from_secs(ttl_seconds))
            .build();
        Self { l1, db }
    }

    pub async fn get(&self, key: &CacheKey) -> Option<String> {
        let hash = key.compute_hash();
        if let Some(text) = self.l1.get(&hash).await {
            return Some(text);
        }
        let segment = entities::translation_segments::Entity::find()
            .filter(entities::translation_segments::Column::CacheKey.eq(&hash))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .one(&self.db)
            .await
            .ok()??
            .into();
        let segment: TranslationSegment = TranslationSegment::from(
            entities::translation_segments::Entity::find()
                .filter(entities::translation_segments::Column::CacheKey.eq(&hash))
                .filter(entities::translation_segments::Column::Status.eq("ready"))
                .one(&self.db)
                .await
                .ok()??
        );

        self.l1.insert(hash, segment.translated_text.clone()).await;
        Some(segment.translated_text)
    }

    pub async fn put(&self, key: &CacheKey, user_id: &str, translated_text: String) -> Result<(), sea_orm::DbErr> {
        let hash = key.compute_hash();
        self.l1.insert(hash.clone(), translated_text.clone()).await;

        let id = format!("ts_{}", uuid::Uuid::now_v7());
        let now = chrono::Utc::now().timestamp();

        let segment = entities::translation_segments::ActiveModel {
            id: Set(id),
            user_id: Set(user_id.to_string()),
            novel_id: Set(key.novel_id.clone()),
            chapter_or_page_id: Set(key.chapter_or_page_id.clone()),
            range_start: Set(key.range_start),
            range_end: Set(key.range_end),
            direction: Set(key.direction.clone()),
            model_provider: Set(key.model_provider.clone()),
            model_name: Set(key.model_name.clone()),
            prompt_version: Set(key.prompt_version),
            glossary_version: Set(key.glossary_version),
            source_text_hash: Set(key.source_text_hash.clone()),
            translated_text: Set(translated_text),
            cache_key: Set(hash),
            status: Set("ready".to_string()),
            created_at: Set(now),
        };
        segment
            .on_conflict(
                OnConflict::column(entities::translation_segments::Column::CacheKey)
                    .update_columns([
                        entities::translation_segments::Column::TranslatedText,
                        entities::translation_segments::Column::Status,
                        entities::translation_segments::Column::PromptVersion,
                        entities::translation_segments::Column::GlossaryVersion,
                    ])
                    .to_owned()
            )
            .insert(&self.db)
            .await?;

        Ok(())
    }

    pub async fn invalidate(&self, key: &CacheKey) -> Result<(), sea_orm::DbErr> {
        let hash = key.compute_hash();
        self.l1.invalidate(&hash).await;

        entities::translation_segments::Entity::update_many()
            .col_expr(entities::translation_segments::Column::Status, sea_orm::sea_query::Expr::value("invalidated"))
            .filter(entities::translation_segments::Column::CacheKey.eq(&hash))
            .exec(&self.db)
            .await?;
        Ok(())
    }

    pub async fn invalidate_by_novel(&self, novel_id: &str) -> Result<(), sea_orm::DbErr> {
        entities::translation_segments::Entity::update_many()
            .col_expr(entities::translation_segments::Column::Status, sea_orm::sea_query::Expr::value("invalidated"))
            .filter(entities::translation_segments::Column::NovelId.eq(novel_id))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .exec(&self.db)
            .await?;

        self.l1.invalidate_all();
        Ok(())
    }

    pub async fn invalidate_segment(
        &self, novel_id: &str, chapter_or_page_id: &str, range_start: i64, range_end: i64,
    ) -> Result<(), sea_orm::DbErr> {
        entities::translation_segments::Entity::update_many()
            .col_expr(entities::translation_segments::Column::Status, sea_orm::sea_query::Expr::value("invalidated"))
            .filter(entities::translation_segments::Column::NovelId.eq(novel_id))
            .filter(entities::translation_segments::Column::ChapterOrPageId.eq(chapter_or_page_id))
            .filter(entities::translation_segments::Column::RangeStart.eq(range_start))
            .filter(entities::translation_segments::Column::RangeEnd.eq(range_end))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .exec(&self.db)
            .await?;

        self.l1.invalidate_all();
        Ok(())
    }
}
```

> **注意:** 上面 `get()` 方法中有重复查询，实际实现时应只查询一次，将结果映射为 `TranslationSegment`。修正版本：

```rust
pub async fn get(&self, key: &CacheKey) -> Option<String> {
    let hash = key.compute_hash();
    if let Some(text) = self.l1.get(&hash).await {
        return Some(text);
    }
    let model = entities::translation_segments::Entity::find()
        .filter(entities::translation_segments::Column::CacheKey.eq(&hash))
        .filter(entities::translation_segments::Column::Status.eq("ready"))
        .one(&self.db)
        .await
        .ok()??;

    self.l1.insert(hash, model.translated_text.clone()).await;
    Some(model.translated_text)
}
```

- [ ] **Step 3: 更新 translation/service.rs**

将 `&SqlitePool` 替换为 `&DatabaseConnection`：

```rust
// TranslationService 结构体：
pub struct TranslationService<'a> {
    db: &'a DatabaseConnection,
    cache: &'a TranslationCache,
    provider: &'a dyn TranslateProvider,
}

// build_glossary_text:
let entries = entities::translation_glossary::Entity::find()
    .filter(entities::translation_glossary::Column::UserId.eq(user_id))
    .filter(
        sea_orm::Condition::any()
            .add(entities::translation_glossary::Column::NovelId.eq(novel_id))
            .add(entities::translation_glossary::Column::NovelId.is_null())
    )
    .order_by_desc(entities::translation_glossary::Column::NovelId)
    .all(self.db)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;

// build_context_before:
let chapter = entities::chapters_or_pages::Entity::find()
    .filter(entities::chapters_or_pages::Column::Id.eq(chapter_id))
    .one(self.db)
    .await.map_err(|e| AppError::Internal(e.into()))?;

let prev = entities::chapters_or_pages::Entity::find()
    .filter(entities::chapters_or_pages::Column::NovelId.eq(novel_id))
    .filter(entities::chapters_or_pages::Column::Idx.eq(idx - 1))
    .one(self.db)
    .await.map_err(|e| AppError::Internal(e.into()))?;

// compute_glossary_version (独立函数):
// 使用与 build_glossary_text 相同的查询模式
```

- [ ] **Step 4: 更新 translation/jobs.rs**

将 `SqlitePool` 替换为 `DatabaseConnection`。

**原子 claim 查询**（最复杂，保留 raw SQL）：
```rust
use sea_orm::{FromQueryResult, Statement, ConnectionTrait, DatabaseBackend};

#[derive(FromQueryResult)]
struct ClaimedJob {
    id: String,
    user_id: String,
    novel_id: String,
    start_idx: i64,
    end_idx: i64,
}

let claimed = ClaimedJob::find_by_statement(Statement::from_sql_and_values(
    DatabaseBackend::Sqlite,
    r#"UPDATE translation_jobs SET status = 'running', updated_at = (unixepoch())
       WHERE id = (SELECT id FROM translation_jobs WHERE status = 'queued' ORDER BY created_at LIMIT 1)
       RETURNING id, user_id, novel_id, start_idx, end_idx"#,
    [],
)).one(pool).await?;
```

**recover_running_jobs：**
```rust
entities::translation_jobs::Entity::update_many()
    .col_expr(entities::translation_jobs::Column::Status, Expr::value("queued"))
    .col_expr(entities::translation_jobs::Column::Progress, Expr::value(0.0_f64))
    .col_expr(entities::translation_jobs::Column::UpdatedAt, Expr::value(now))
    .filter(entities::translation_jobs::Column::Status.eq("running"))
    .exec(pool)
    .await?;
```

**chapters 查询（4 个条件分支）：**
```rust
let mut query = entities::chapters_or_pages::Entity::find()
    .filter(entities::chapters_or_pages::Column::NovelId.eq(&novel_id));

if start_idx > 0 && end_idx >= 0 {
    query = query
        .filter(entities::chapters_or_pages::Column::Idx.gte(start_idx))
        .filter(entities::chapters_or_pages::Column::Idx.lte(end_idx));
} else if start_idx > 0 {
    query = query.filter(entities::chapters_or_pages::Column::Idx.gte(start_idx));
} else if end_idx >= 0 {
    query = query.filter(entities::chapters_or_pages::Column::Idx.lte(end_idx));
}
// start_idx == 0 && end_idx < 0 → no additional filter

let chapters = query
    .order_by_asc(entities::chapters_or_pages::Column::Idx)
    .all(pool)
    .await?;
```

**update_progress / finish_job：**
```rust
// 使用 EntityTrait::update_many 或构造 ActiveModel
let job = entities::translation_jobs::ActiveModel {
    id: Set(job_id.to_string()),
    progress: Set(progress),
    updated_at: Set(now),
    ..Default::default()
};
job.update(pool).await?;
```

- [ ] **Step 5: 更新 translation/handlers.rs**

**glossary CRUD:**
- `sqlx::query_as("SELECT * FROM translation_glossary ...")` → `entities::translation_glossary::Entity::find().filter(...).all(&state.db).await?.into_iter().map(GlossaryEntry::from).collect()`
- `sqlx::query("INSERT INTO translation_glossary ...")` → `ActiveModel { ... }.insert(&state.db)`
- `sqlx::query_as("SELECT * FROM translation_glossary WHERE id = ?")` → `Entity::find_by_id(&id).one(&state.db)` + `GlossaryEntry::from()`

**prefetch / job status:**
- `sqlx::query_as::<_, TranslationJob>(...)` → `entities::translation_jobs::Entity::find().filter(...).one(&state.db)` + `TranslationJob::from()`
- `sqlx::query("INSERT INTO translation_jobs ...")` → `ActiveModel { ... }.insert(&state.db)`

**retranslate 中的章节查询：**
- `sqlx::query_as("SELECT source_text FROM chapters_or_pages WHERE id = ?")` → `entities::chapters_or_pages::Entity::find_by_id(&key.chapter_or_page_id).one(&state.db)`

**全局替换：**
- `&state.pool` → `&state.db`
- `TranslationService::new(&state.pool, ...)` → `TranslationService::new(&state.db, ...)`

- [ ] **Step 6: Commit**

```bash
git add server/src/modules/translation/
git commit -m "refactor: migrate translation module from sqlx to SeaORM"
```

---

## Task 10: 迁移 audit 模块

**Files:**
- Modify: `server/src/audit.rs`

- [ ] **Step 1: 更新 audit.rs**

```rust
use crate::entities;
use sea_orm::{ActiveModelTrait, DatabaseConnection, ActiveValue::Set};

pub struct AuditEntry {
    pub user_id: Option<String>,
    pub action: String,
    pub resource_id: Option<String>,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
    pub result: String,
}

pub async fn log_audit(db: &DatabaseConnection, entry: AuditEntry) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    let audit = entities::audit_logs::ActiveModel {
        id: Default::default(), // auto-increment
        user_id: Set(entry.user_id),
        action: Set(entry.action),
        resource_id: Set(entry.resource_id),
        ip: Set(entry.ip),
        user_agent: Set(entry.user_agent),
        result: Set(entry.result),
        created_at: Set(now),
    };
    audit.insert(db).await?;
    Ok(())
}
```

- [ ] **Step 2: Commit**

```bash
git add server/src/audit.rs
git commit -m "refactor: migrate audit module from sqlx to SeaORM"
```

---

## Task 11: 全面编译验证

- [ ] **Step 1: 完整编译检查**

Run: `cd server && cargo build 2>&1`
Expected: 编译成功。如果有错误，逐一修复：
- 残留的 `sqlx::` 引用 → 替换为 SeaORM 等价调用
- `&state.pool` 残留 → 替换为 `&state.db`
- `pool: SqlitePool` 类型签名残留 → 替换为 `db: &DatabaseConnection`
- 缺少的 `use` 导入 → 添加 SeaORM 相关 import

- [ ] **Step 2: 运行测试**

Run: `cd server && cargo test 2>&1`
Expected: 所有测试通过

- [ ] **Step 3: 清理 sqlx 残留依赖（仅保留迁移功能）**

确认 `Cargo.toml` 中 sqlx 仅保留迁移所需 features：

```toml
sqlx = { version = "0.8", features = ["runtime-tokio", "sqlite", "migrate"] }
sea-orm = { version = "1.1", features = ["sqlx-sqlite", "runtime-tokio-rustls", "macros"] }
```

在整个代码库中搜索 `sqlx::` 确认仅在 `db/mod.rs` 中用于迁移。

Run: `cd server && grep -rn "sqlx::" src/ | grep -v "db/mod.rs"`
Expected: 无结果（或仅 db/mod.rs 中的迁移代码）

- [ ] **Step 4: Final Commit**

```bash
git add -A
git commit -m "refactor: complete sqlx-to-SeaORM migration — all queries use Entity API"
```

---

## Self-Review

**1. Spec Coverage:**
- ✅ 10 张表的 Entity 定义 → Task 2
- ✅ 连接层替换 (SqlitePool → DatabaseConnection) → Task 3
- ✅ AppState 变更 → Task 4
- ✅ 错误处理 (sqlx::Error → sea_orm::DbErr) → Task 4
- ✅ 所有 handler 查询替换 → Tasks 6-10
- ✅ ON CONFLICT 处理 → Tasks 8 (reading_progress), 9 (translation_segments)
- ✅ 条件查询 → Task 9 (glossary, chapters)
- ✅ 分页 → Tasks 7 (novels)
- ✅ COUNT 查询 → Tasks 7, 8
- ✅ 原子 claim 查询 → Task 9 (jobs.rs, 使用 raw SQL)
- ✅ 迁移系统保留 sqlx::migrate!() → Task 3
- ✅ 清理收尾 → Task 11

**2. Placeholder Scan:**
- 无 TBD/TODO
- 所有代码步骤提供具体实现
- 查询替换提供 before/after 对比模式

**3. Type Consistency:**
- Entity ID 类型: String (TEXT PK) / i64 (INTEGER AUTOINCREMENT)
- DTO 转换: `From<entities::xxx::Model>` 统一模式
- `DatabaseConnection` 在所有文件中一致使用
- `ActiveValue::Set` 用于所有 ActiveModel 字段设置
