# P0+P1 完整修复实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 将项目从"可运行雏形"推进到"翻译闭环 + 安全达标 + 前后端一致"状态。

**Architecture:** 在现有 Axum 单服务架构上，补全翻译 API 闭环（prefetch/retranslate/jobs/glossary）、收紧安全基线（CORS + 限流 + 注册增强）、对齐前后端一致性。翻译预任务采用进程内 tokio worker 消费 DB 队列。

**Tech Stack:** Rust (Axum 0.8, SQLx 0.8, SQLite, Moka cache), TypeScript (Vue 3, Pinia, Axios)

**Spec:** `docs/superpowers/specs/2026-05-24-p0-p1-remediation-design.md`

---

## File Structure

### 新建文件

| 文件 | 职责 |
|---|---|
| `server/src/middleware/mod.rs` | middleware 模块入口 |
| `server/src/middleware/rate_limit.rs` | IP+接口分组令牌桶限流 |
| `server/src/modules/translation/jobs.rs` | 预翻译 worker 循环逻辑 |

### 修改文件

| 文件 | 改动概述 |
|---|---|
| `server/src/lib.rs` | 添加 `pub mod middleware` |
| `server/src/config.rs` | 添加 `app_cors_allow_any`, `smtp_configured()` 方法 |
| `server/src/state.rs` | 添加 `CancellationToken` 字段 |
| `server/src/app.rs` | CORS 收紧，挂载限流 layer，注册公开配置路由 |
| `server/src/main.rs` | spawn worker，优雅关闭 |
| `server/src/modules/auth/routes.rs` | 添加 `GET /auth/public-config` |
| `server/src/modules/auth/handlers.rs` | SMTP 缺失时返回 503，添加 `get_public_config` handler |
| `server/src/modules/translation/mod.rs` | 添加 `pub mod jobs` |
| `server/src/modules/translation/routes.rs` | 添加 prefetch/retranslate/jobs/glossary 路由 |
| `server/src/modules/translation/handlers.rs` | 添加对应 handler 函数 |
| `server/src/modules/translation/models.rs` | 添加请求/响应模型 |
| `server/src/modules/translation/service.rs` | glossary_version 真值化 |
| `server/src/modules/translation/cache.rs` | 添加按 novel_id 批量失效方法 |
| `web/src/api/client.ts` | 统一错误对象结构 |
| `web/src/api/auth.ts` | 添加 `getPublicConfig` 方法 |
| `web/src/stores/auth.ts` | 添加 `registrationEnabled` 状态，init 时获取 |
| `web/src/router/index.ts` | 注册路由守卫 |
| `web/src/stores/reader.ts` | resumeReading 恢复滚动偏移 |
| `web/src/pages/LoginPage.vue` | 注册链接按开关显隐 |

---

## Task 1: CORS 收紧

**Files:**
- Modify: `server/src/config.rs`
- Modify: `server/src/app.rs`

- [ ] **Step 1: 在 Config 中添加 CORS 开关字段**

在 `server/src/config.rs` 的 `Config` struct 中添加字段：

```rust
pub app_cors_allow_any: bool,
```

在 `from_env()` 中添加：

```rust
app_cors_allow_any: env_or_parse("APP_CORS_ALLOW_ANY", false),
```

- [ ] **Step 2: 修改 CORS 配置**

修改 `server/src/app.rs`：

```rust
use axum::http::header::HeaderName;
use tower_http::cors::{Any, CorsLayer, AllowOrigin};
use std::str::FromStr;

// 在 build_router 函数中替换 cors 构建部分：
let cors = if state.config.app_cors_allow_any {
    CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ])
        .allow_headers([
            header::CONTENT_TYPE,
            HeaderName::from_static("x-requested-with"),
        ])
} else {
    let origin: axum::http::HeaderValue =
        state.config.app_base_url.parse()
            .expect("APP_BASE_URL must be a valid URL for CORS");
    CorsLayer::new()
        .allow_origin(origin)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ])
        .allow_headers([
            header::CONTENT_TYPE,
            HeaderName::from_static("x-requested-with"),
        ])
};
```

- [ ] **Step 3: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功

- [ ] **Step 4: 提交**

```bash
git add server/src/config.rs server/src/app.rs
git commit -m "feat(security): restrict CORS to APP_BASE_URL, allow Any only in dev mode"
```

---

## Task 2: 限流中间件

**Files:**
- Create: `server/src/middleware/mod.rs`
- Create: `server/src/middleware/rate_limit.rs`
- Modify: `server/src/lib.rs`
- Modify: `server/src/app.rs`

- [ ] **Step 1: 创建 middleware 模块入口**

创建 `server/src/middleware/mod.rs`：

```rust
pub mod rate_limit;
```

- [ ] **Step 2: 在 lib.rs 中注册模块**

在 `server/src/lib.rs` 的 mod 声明中添加：

```rust
pub mod middleware;
```

- [ ] **Step 3: 实现令牌桶限流**

创建 `server/src/middleware/rate_limit.rs`：

```rust
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use tokio::sync::Mutex;

use crate::state::AppState;

#[derive(Debug)]
struct TokenBucket {
    tokens: f64,
    max_tokens: f64,
    refill_rate: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(max_tokens: u32, per_min: u32) -> Self {
        Self {
            tokens: max_tokens as f64,
            max_tokens: max_tokens as f64,
            refill_rate: per_min as f64 / 60.0,
            last_refill: Instant::now(),
        }
    }

    fn try_consume(&mut self) -> bool {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.refill_rate).min(self.max_tokens);
        self.last_refill = now;

        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum RateLimitGroup {
    Auth,
    Upload,
    Translate,
}

pub struct RateLimiter {
    buckets: Arc<Mutex<HashMap<(String, RateLimitGroup), TokenBucket>>>,
    limits: HashMap<RateLimitGroup, (u32, u32)>,
}

impl RateLimiter {
    pub fn new(
        login_per_min: u32,
        upload_per_min: u32,
        translate_per_min: u32,
    ) -> Self {
        let mut limits = HashMap::new();
        limits.insert(RateLimitGroup::Auth, (login_per_min, login_per_min));
        limits.insert(RateLimitGroup::Upload, (upload_per_min, upload_per_min));
        limits.insert(RateLimitGroup::Translate, (translate_per_min, translate_per_min));

        Self {
            buckets: Arc::new(Mutex::new(HashMap::new())),
            limits,
        }
    }

    async fn check(&self, ip: &str, group: RateLimitGroup) -> bool {
        let key = (ip.to_string(), group);
        let mut buckets = self.buckets.lock().await;

        let (max, per_min) = self.limits[&group];
        let bucket = buckets
            .entry(key)
            .or_insert_with(|| TokenBucket::new(max, per_min));

        bucket.try_consume()
    }
}

fn classify_path(path: &str) -> Option<RateLimitGroup> {
    if path.starts_with("/api/v1/auth/login") || path.starts_with("/api/v1/auth/register") {
        Some(RateLimitGroup::Auth)
    } else if path.starts_with("/api/v1/novels") && path.ends_with("/upload") {
        Some(RateLimitGroup::Upload)
    } else if path.starts_with("/api/v1/translation/") {
        Some(RateLimitGroup::Translate)
    } else {
        None
    }
}

fn extract_client_ip(headers: &axum::http::HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .or_else(|| headers.get("x-real-ip"))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or(s).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

pub async fn rate_limit_middleware(
    axum::extract::State(state): axum::extract::State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let ip = extract_client_ip(req.headers());

    if let Some(group) = classify_path(&path) {
        if !state.rate_limiter.check(&ip, group).await {
            let body = json!({
                "code": 42900,
                "message": "rate_limit_exceeded",
                "data": null,
            });
            return (StatusCode::TOO_MANY_REQUESTS, axum::Json(body)).into_response();
        }
    }

    next.run(req).await
}
```

- [ ] **Step 4: 将 RateLimiter 添加到 AppState**

修改 `server/src/state.rs`：

```rust
use crate::config::Config;
use crate::middleware::rate_limit::RateLimiter;
use crate::modules::translation::cache::TranslationCache;
use sqlx::SqlitePool;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub config: Arc<Config>,
    pub translation_cache: Arc<TranslationCache>,
    pub rate_limiter: Arc<RateLimiter>,
    pub cancel_token: CancellationToken,
}

impl AppState {
    pub fn new(pool: SqlitePool, config: Config) -> Self {
        let translation_cache = Arc::new(TranslationCache::new(
            pool.clone(),
            config.cache_l1_capacity,
            config.cache_l1_ttl_seconds,
        ));
        let rate_limiter = Arc::new(RateLimiter::new(
            config.rate_limit_login_per_min,
            config.rate_limit_upload_per_min,
            config.rate_limit_translate_per_min,
        ));
        let cancel_token = CancellationToken::new();

        Self {
            pool,
            config: Arc::new(config),
            translation_cache,
            rate_limiter,
            cancel_token,
        }
    }
}
```

- [ ] **Step 5: 在 app.rs 中注册限流 layer**

在 `server/src/app.rs` 的 `build_router` 函数中，在 cors layer 之前添加限流 layer：

```rust
use crate::middleware::rate_limit::rate_limit_middleware;

// 在 router 变量构建之后、layer 之前：
let router = Router::new().nest("/api/v1", api_v1);

// ... static file serving ...

router
    .layer(axum::middleware::from_fn_with_state(state.clone(), rate_limit_middleware))
    .layer(ServiceBuilder::new().layer(TraceLayer::new_for_http()).layer(cors))
    .with_state(state)
```

注意：限流 layer 需要在 CORS layer 之前（从外到内），所以 `from_fn_with_state` 先于 `TraceLayer` 和 `cors`。

- [ ] **Step 6: 添加 tokio-util 依赖**

在 `server/Cargo.toml` 的 `[dependencies]` 中添加：

```toml
tokio-util = "0.7"
```

- [ ] **Step 7: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功

- [ ] **Step 8: 提交**

```bash
git add server/src/middleware/ server/src/lib.rs server/src/state.rs server/src/app.rs server/Cargo.toml
git commit -m "feat(security): add IP-based rate limiting middleware with token bucket"
```

---

## Task 3: 注册安全增强 + 公开配置接口

**Files:**
- Modify: `server/src/config.rs`
- Modify: `server/src/modules/auth/handlers.rs`
- Modify: `server/src/modules/auth/routes.rs`

- [ ] **Step 1: 在 Config 中添加 smtp_configured 方法**

在 `server/src/config.rs` 的 `impl Config` 中添加：

```rust
pub fn smtp_configured(&self) -> bool {
    !self.smtp_host.is_empty()
        && !self.smtp_username.is_empty()
        && !self.smtp_password.is_empty()
}
```

- [ ] **Step 2: 修改 send_verification_email 逻辑**

修改 `server/src/modules/auth/handlers.rs` 中的 `send_verification_email` 函数：

```rust
async fn send_verification_email(
    state: &AppState,
    email: &str,
    code: &str,
) -> AppResult<()> {
    if !state.config.smtp_configured() {
        if state.config.auth_registration_enabled {
            return Err(AppError::BadRequest("email_service_not_configured".into()));
        }
        tracing::warn!("SMTP not configured, skipping email send for {}", email);
        return Ok(());
    }

    if cfg!(debug_assertions) {
        tracing::info!("Verification code for {}: {}", email, code);
    }

    // ... 原有 lettre 发送逻辑保持不变 ...
```

关键改动：
- SMTP 未配置 + 注册开启 → 返回错误而非假成功
- 仅在 debug 模式输出验证码日志

- [ ] **Step 3: 添加 get_public_config handler**

在 `server/src/modules/auth/handlers.rs` 末尾添加：

```rust
pub async fn get_public_config(
    State(state): State<AppState>,
) -> AppResult<Response> {
    Ok(ApiResponse::success_with(serde_json::json!({
        "registration_enabled": state.config.auth_registration_enabled,
    })))
}
```

- [ ] **Step 4: 注册公开配置路由**

修改 `server/src/modules/auth/routes.rs`：

```rust
pub fn auth_routes() -> Router<AppState> {
    Router::new()
        .route("/auth/register/send-code", post(handlers::register_send_code))
        .route("/auth/register", post(handlers::register))
        .route("/auth/login", post(handlers::login))
        .route("/auth/logout", post(handlers::logout))
        .route("/auth/session", get(handlers::get_session_info))
        .route("/auth/public-config", get(handlers::get_public_config))
}
```

- [ ] **Step 5: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功

- [ ] **Step 6: 提交**

```bash
git add server/src/config.rs server/src/modules/auth/
git commit -m "feat(auth): add public-config endpoint, reject registration when SMTP misconfigured"
```

---

## Task 4: 翻译路由骨架 — Models

**Files:**
- Modify: `server/src/modules/translation/models.rs`

- [ ] **Step 1: 添加新的请求/响应模型**

在 `server/src/modules/translation/models.rs` 末尾追加：

```rust
// --- Prefetch ---

#[derive(Debug, Deserialize)]
pub struct PrefetchRequest {
    pub novel_id: String,
    pub start_idx: Option<i64>,
    pub end_idx: Option<i64>,
    pub target_lang: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PrefetchResponse {
    pub job_id: String,
    pub status: String,
}

// --- Retranslate ---

#[derive(Debug, Deserialize)]
pub struct RetranslateRequest {
    pub novel_id: String,
    pub segment_keys: Vec<SegmentKey>,
    pub target_lang: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SegmentKey {
    pub chapter_or_page_id: String,
    pub range_start: i64,
    pub range_end: i64,
}

#[derive(Debug, Serialize)]
pub struct RetranslateResponse {
    pub results: Vec<RetranslateItem>,
}

#[derive(Debug, Serialize)]
pub struct RetranslateItem {
    pub chapter_or_page_id: String,
    pub range_start: i64,
    pub range_end: i64,
    pub translated_text: String,
}

// --- Job Status ---

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct TranslationJob {
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub start_idx: i64,
    pub end_idx: i64,
    pub status: String,
    pub progress: f64,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Serialize)]
pub struct JobStatusResponse {
    pub job_id: String,
    pub status: String,
    pub progress: f64,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<TranslationJob> for JobStatusResponse {
    fn from(j: TranslationJob) -> Self {
        Self {
            job_id: j.id,
            status: j.status,
            progress: j.progress,
            error: j.error_message,
            created_at: j.created_at,
            updated_at: j.updated_at,
        }
    }
}

// --- Glossary ---

#[derive(Debug, Deserialize)]
pub struct CreateGlossaryRequest {
    pub novel_id: Option<String>,
    pub source_term: String,
    pub target_term: String,
    pub term_type: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateGlossaryRequest {
    pub source_term: Option<String>,
    pub target_term: Option<String>,
    pub term_type: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct GlossaryEntry {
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
```

- [ ] **Step 2: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功（可能有 unused warning，正常）

- [ ] **Step 3: 提交**

```bash
git add server/src/modules/translation/models.rs
git commit -m "feat(translation): add request/response models for prefetch, retranslate, jobs, glossary"
```

---

## Task 5: Glossary CRUD Handlers

**Files:**
- Modify: `server/src/modules/translation/handlers.rs`
- Modify: `server/src/modules/translation/routes.rs`

- [ ] **Step 1: 添加 glossary CRUD handler 函数**

在 `server/src/modules/translation/handlers.rs` 末尾追加：

```rust
// --- Glossary CRUD ---

pub async fn list_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> AppResult<Response> {
    let novel_id = params.get("novel_id");

    let entries: Vec<GlossaryEntry> = if let Some(nid) = novel_id {
        sqlx::query_as(
            "SELECT * FROM translation_glossary WHERE user_id = ? AND (novel_id = ? OR novel_id IS NULL) ORDER BY updated_at DESC",
        )
        .bind(&auth_user.user.id)
        .bind(nid)
        .fetch_all(&state.pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT * FROM translation_glossary WHERE user_id = ? ORDER BY updated_at DESC",
        )
        .bind(&auth_user.user.id)
        .fetch_all(&state.pool)
        .await?
    };

    Ok(ApiResponse::success_with(entries))
}

pub async fn create_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<CreateGlossaryRequest>,
) -> AppResult<Response> {
    let id = format!("tg_{}", uuid::Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();
    let term_type = req.term_type.unwrap_or_else(|| "term".to_string());

    sqlx::query(
        "INSERT INTO translation_glossary (id, user_id, novel_id, source_term, target_term, term_type, note, version, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?)",
    )
    .bind(&id)
    .bind(&auth_user.user.id)
    .bind(&req.novel_id)
    .bind(&req.source_term)
    .bind(&req.target_term)
    .bind(&term_type)
    .bind(&req.note)
    .bind(now)
    .execute(&state.pool)
    .await?;

    let entry: GlossaryEntry = sqlx::query_as("SELECT * FROM translation_glossary WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;

    Ok(ApiResponse::success_with(entry))
}

pub async fn update_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(entry_id): axum::extract::Path<String>,
    axum::Json(req): axum::Json<UpdateGlossaryRequest>,
) -> AppResult<Response> {
    let existing: GlossaryEntry = sqlx::query_as("SELECT * FROM translation_glossary WHERE id = ? AND user_id = ?")
        .bind(&entry_id)
        .bind(&auth_user.user.id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound("glossary_entry_not_found".into()))?;

    let now = chrono::Utc::now().timestamp();
    let source = req.source_term.unwrap_or(existing.source_term);
    let target = req.target_term.unwrap_or(existing.target_term);
    let tt = req.term_type.unwrap_or(existing.term_type);
    let note = req.note.or(existing.note);

    sqlx::query(
        "UPDATE translation_glossary SET source_term = ?, target_term = ?, term_type = ?, note = ?, version = version + 1, updated_at = ? WHERE id = ?",
    )
    .bind(&source)
    .bind(&target)
    .bind(&tt)
    .bind(&note)
    .bind(now)
    .bind(&entry_id)
    .execute(&state.pool)
    .await?;

    let entry: GlossaryEntry = sqlx::query_as("SELECT * FROM translation_glossary WHERE id = ?")
        .bind(&entry_id)
        .fetch_one(&state.pool)
        .await?;

    Ok(ApiResponse::success_with(entry))
}

pub async fn delete_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(entry_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let result = sqlx::query("DELETE FROM translation_glossary WHERE id = ? AND user_id = ?")
        .bind(&entry_id)
        .bind(&auth_user.user.id)
        .execute(&state.pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(AppError::NotFound("glossary_entry_not_found".into()));
    }

    Ok(ApiResponse::success())
}
```

同时需要在文件顶部的 use 语句中添加新类型的导入：

```rust
use super::models::*;
```

（已有 `use super::models::*;`，确认 `GlossaryEntry`, `CreateGlossaryRequest`, `UpdateGlossaryRequest` 通过 `*` 导入即可）

- [ ] **Step 2: 注册 glossary 路由**

修改 `server/src/modules/translation/routes.rs`：

```rust
use axum::routing::{delete, get, post, put};
use axum::Router;

use crate::state::AppState;
use super::handlers;

pub fn translation_routes() -> Router<AppState> {
    Router::new()
        .route("/translation/instant", post(handlers::instant_translate))
        .route("/translation/prefetch", post(handlers::prefetch_translate))
        .route("/translation/retranslate", post(handlers::retranslate))
        .route("/translation/jobs/{job_id}", get(handlers::get_job_status))
        .route("/translation/glossary", get(handlers::list_glossary).post(handlers::create_glossary))
        .route("/translation/glossary/{entry_id}", put(handlers::update_glossary).delete(handlers::delete_glossary))
}
```

注意：`prefetch_translate`、`retranslate`、`get_job_status` 三个 handler 将在后续 Task 中实现。此处先添加占位 handler 以通过编译。

- [ ] **Step 3: 添加占位 handler（通过编译用）**

在 `server/src/modules/translation/handlers.rs` 中添加：

```rust
pub async fn prefetch_translate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<PrefetchRequest>,
) -> AppResult<Response> {
    let _ = (&state, &auth_user, &req);
    Err(crate::error::AppError::BadRequest("not_implemented".into()))
}

pub async fn retranslate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<RetranslateRequest>,
) -> AppResult<Response> {
    let _ = (&state, &auth_user, &req);
    Err(crate::error::AppError::BadRequest("not_implemented".into()))
}

pub async fn get_job_status(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(job_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let _ = &auth_user;
    let job: TranslationJob = sqlx::query_as("SELECT * FROM translation_jobs WHERE id = ?")
        .bind(&job_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound("job_not_found".into()))?;

    Ok(ApiResponse::success_with(JobStatusResponse::from(job)))
}
```

- [ ] **Step 4: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功

- [ ] **Step 5: 提交**

```bash
git add server/src/modules/translation/handlers.rs server/src/modules/translation/routes.rs
git commit -m "feat(translation): add glossary CRUD, job status, prefetch/retranslate placeholders"
```

---

## Task 6: 预翻译入队

**Files:**
- Modify: `server/src/modules/translation/handlers.rs`

- [ ] **Step 1: 实现 prefetch handler**

替换 Task 5 中的 `prefetch_translate` 占位实现：

```rust
pub async fn prefetch_translate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<PrefetchRequest>,
) -> AppResult<Response> {
    let start_idx = req.start_idx.unwrap_or(0);
    let end_idx = req.end_idx.unwrap_or(-1);

    // Check for existing queued/running job (dedup)
    let existing: Option<TranslationJob> = sqlx::query_as(
        "SELECT * FROM translation_jobs WHERE user_id = ? AND novel_id = ? AND status IN ('queued', 'running') ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&auth_user.user.id)
    .bind(&req.novel_id)
    .fetch_optional(&state.pool)
    .await?;

    if let Some(job) = existing {
        return Ok(ApiResponse::success_with(PrefetchResponse {
            job_id: job.id,
            status: job.status,
        }));
    }

    let id = format!("tj_{}", uuid::Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();

    sqlx::query(
        "INSERT INTO translation_jobs (id, user_id, novel_id, start_idx, end_idx, batch_chars, concurrency, status, progress, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, 'queued', 0.0, ?, ?)",
    )
    .bind(&id)
    .bind(&auth_user.user.id)
    .bind(&req.novel_id)
    .bind(start_idx)
    .bind(end_idx)
    .bind(state.config.prefetch_batch_chars)
    .bind(state.config.prefetch_concurrency)
    .bind(now)
    .bind(now)
    .execute(&state.pool)
    .await?;

    Ok(ApiResponse::success_with(PrefetchResponse {
        job_id: id,
        status: "queued".to_string(),
    }))
}
```

- [ ] **Step 2: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功

- [ ] **Step 3: 提交**

```bash
git add server/src/modules/translation/handlers.rs
git commit -m "feat(translation): implement prefetch enqueue with dedup"
```

---

## Task 7: 进程内 Worker

**Files:**
- Create: `server/src/modules/translation/jobs.rs`
- Modify: `server/src/modules/translation/mod.rs`
- Modify: `server/src/main.rs`

- [ ] **Step 1: 创建 worker 模块**

创建 `server/src/modules/translation/jobs.rs`：

```rust
use sqlx::SqlitePool;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::modules::translation::cache::TranslationCache;
use crate::modules::translation::providers::openai_chat::OpenAIChatProvider;
use crate::modules::translation::providers::TranslateProvider;
use crate::modules::translation::service::TranslationService;
use crate::modules::translation::models::InstantTranslationRequest;

pub async fn run_worker(
    pool: SqlitePool,
    cache: TranslationCache,
    config: Config,
    cancel: CancellationToken,
) {
    tracing::info!("translation worker started");

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                tracing::info!("translation worker shutting down, recovering running jobs");
                recover_running_jobs(&pool).await;
                break;
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                if let Err(e) = poll_and_execute(&pool, &cache, &config).await {
                    tracing::error!("worker poll error: {:?}", e);
                }
            }
        }
    }
}

async fn recover_running_jobs(pool: &SqlitePool) {
    let now = chrono::Utc::now().timestamp();
    match sqlx::query(
        "UPDATE translation_jobs SET status = 'queued', progress = 0.0, updated_at = ? WHERE status = 'running'",
    )
    .bind(now)
    .execute(pool)
    .await
    {
        Ok(result) => {
            if result.rows_affected() > 0 {
                tracing::info!("recovered {} running jobs back to queued", result.rows_affected());
            }
        }
        Err(e) => tracing::error!("failed to recover jobs: {:?}", e),
    }
}

async fn poll_and_execute(
    pool: &SqlitePool,
    cache: &TranslationCache,
    config: &Config,
) -> Result<(), sqlx::Error> {
    // Atomically claim one queued job
    let now = chrono::Utc::now().timestamp();
    let claimed = sqlx::query(
        "UPDATE translation_jobs SET status = 'running', updated_at = ? WHERE id = (
            SELECT id FROM translation_jobs WHERE status = 'queued' ORDER BY created_at LIMIT 1
        ) RETURNING id, user_id, novel_id, start_idx, end_idx",
    )
    .bind(now)
    .fetch_optional(pool)
    .await?;

    let row = match claimed {
        Some(r) => r,
        None => return Ok(()),
    };

    let job_id: String = row.get("id");
    let user_id: String = row.get("user_id");
    let novel_id: String = row.get("novel_id");
    let start_idx: i64 = row.get("start_idx");
    let end_idx: i64 = row.get("end_idx");

    tracing::info!("worker claimed job {} for novel {}", job_id, novel_id);

    // Get chapters to translate
    let mut query = String::from(
        "SELECT id, idx, source_text FROM chapters_or_pages WHERE novel_id = ?",
    );
    let mut params: Vec<Box<dyn FnOnce(sqlx::query::Query<'_, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'_>>)> > = vec![];

    if start_idx > 0 {
        query.push_str(" AND idx >= ?");
    }
    if end_idx >= 0 {
        query.push_str(" AND idx <= ?");
    }
    query.push_str(" ORDER BY idx");

    let chapters: Vec<(String, i64, String)> = if start_idx == 0 && end_idx < 0 {
        sqlx::query_as(&query)
            .bind(&novel_id)
            .fetch_all(pool)
            .await?
    } else if start_idx > 0 && end_idx >= 0 {
        sqlx::query_as(&query)
            .bind(&novel_id)
            .bind(start_idx)
            .bind(end_idx)
            .fetch_all(pool)
            .await?
    } else if start_idx > 0 {
        sqlx::query_as(&query)
            .bind(&novel_id)
            .bind(start_idx)
            .fetch_all(pool)
            .await?
    } else {
        sqlx::query_as(&query)
            .bind(&novel_id)
            .bind(end_idx)
            .fetch_all(pool)
            .await?
    };

    let total = chapters.len() as f64;
    if total == 0.0 {
        finish_job(pool, &job_id, "done", 1.0, None).await?;
        return Ok(());
    }

    let provider = OpenAIChatProvider::new(
        &config.openai_api_key,
        &config.openai_base_url,
        config.openai_timeout_seconds,
    );
    let service = TranslationService::new(pool, cache, &provider);

    let mut completed = 0usize;
    let mut last_error: Option<String> = None;

    for (chapter_id, _idx, source_text) in &chapters {
        let text_len = source_text.len() as i64;
        let batch_chars = config.prefetch_batch_chars as i64;

        let mut pos = 0i64;
        while pos < text_len {
            let end = std::cmp::min(pos + batch_chars, text_len);
            let segment = &source_text[pos as usize..end as usize];

            let req = InstantTranslationRequest {
                novel_id: novel_id.clone(),
                chapter_or_page_id: chapter_id.clone(),
                range_start: pos,
                range_end: end,
                source_text: segment.to_string(),
                direction: None,
                provider: None,
                api_mode: None,
                model: None,
            };

            match service.translate(&req, &user_id).await {
                Ok(_) => {}
                Err(e) => {
                    last_error = Some(format!("{:?}", e));
                    tracing::warn!("worker translate error for job {}: {:?}", job_id, e);
                }
            }

            pos = end;
        }

        completed += 1;
        let progress = completed as f64 / total;
        update_progress(pool, &job_id, progress).await?;
    }

    let (final_status, final_progress) = if completed == chapters.len() {
        ("done", 1.0)
    } else {
        ("failed", completed as f64 / total)
    };

    finish_job(pool, &job_id, final_status, final_progress, last_error).await?;
    Ok(())
}

async fn update_progress(
    pool: &SqlitePool,
    job_id: &str,
    progress: f64,
) -> Result<(), sqlx::Error> {
    let now = chrono::Utc::now().timestamp();
    sqlx::query(
        "UPDATE translation_jobs SET progress = ?, updated_at = ? WHERE id = ?",
    )
    .bind(progress)
    .bind(now)
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn finish_job(
    pool: &SqlitePool,
    job_id: &str,
    status: &str,
    progress: f64,
    error: Option<String>,
) -> Result<(), sqlx::Error> {
    let now = chrono::Utc::now().timestamp();
    sqlx::query(
        "UPDATE translation_jobs SET status = ?, progress = ?, error_message = ?, updated_at = ? WHERE id = ?",
    )
    .bind(status)
    .bind(progress)
    .bind(&error)
    .bind(now)
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(())
}
```

- [ ] **Step 2: 注册 jobs 模块**

修改 `server/src/modules/translation/mod.rs`：

```rust
pub mod cache;
pub mod handlers;
pub mod jobs;
pub mod models;
pub mod providers;
pub mod routes;
pub mod service;
```

- [ ] **Step 3: 在 main.rs 中 spawn worker**

修改 `server/src/main.rs`，在 `let router = ...` 之前添加：

```rust
use elab_server::modules::translation::jobs;

// Spawn translation worker
let worker_pool = pool.clone();
let worker_cache = state.translation_cache.as_ref().clone();
let worker_config = cfg.clone();
let worker_cancel = state.cancel_token.clone();

tokio::spawn(async move {
    jobs::run_worker(worker_pool, worker_cache, worker_config, worker_cancel).await;
});
```

同时修改 `axum::serve` 部分以支持优雅关闭：

```rust
// Replace: axum::serve(listener, router).await.unwrap();
let shutdown_cancel = state.cancel_token.clone();
axum::serve(listener, router)
    .with_graceful_shutdown(async move {
        shutdown_cancel.cancelled().await;
    })
    .await
    .unwrap();
```

注意：`worker_cache` 需要从 `Arc<TranslationCache>` 获取内部引用。由于 `TranslationCache` 实现了 `Clone`（其内部 `Cache` 实现了 `Clone`，`SqlitePool` 实现了 `Clone`），可以直接解引用 clone。

实际上 `TranslationCache` 当前没有 derive `Clone`。需要给它添加 `Clone`：

修改 `server/src/modules/translation/cache.rs`，在 struct 定义上添加 `#[derive(Clone)]`：

```rust
#[derive(Clone)]
pub struct TranslationCache {
    pub l1: Cache<String, String>,
    pub pool: SqlitePool,
}
```

注意：`pool` 字段改为 `pub` 因为 worker 需要直接访问。或者更好的方式是在 worker 中直接传入 `pool.clone()` 和 `cache.clone()`，让 `TranslationCache` 不暴露 pool。

实际上 `run_worker` 签名已接收独立的 `pool` 和 `cache` 参数。所以只需确保 `TranslationCache` 可 Clone。`moka::future::Cache` 实现了 `Clone`，`SqlitePool` 实现了 `Clone`，所以添加 `#[derive(Clone)]` 即可。

然后在 `main.rs` 中：

```rust
let worker_cache = (*state.translation_cache).clone();
```

- [ ] **Step 4: 添加 Ctrl+C 信号处理**

在 `main.rs` 中，`axum::serve` 之前添加：

```rust
let ctrl_cancel = state.cancel_token.clone();
tokio::spawn(async move {
    tokio::signal::ctrl_c().await.ok();
    tracing::info!("received shutdown signal");
    ctrl_cancel.cancel();
});
```

- [ ] **Step 5: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功

- [ ] **Step 6: 提交**

```bash
git add server/src/modules/translation/jobs.rs server/src/modules/translation/mod.rs server/src/modules/translation/cache.rs server/src/main.rs
git commit -m "feat(translation): add in-process worker with graceful shutdown"
```

---

## Task 8: glossary_version 真值化

**Files:**
- Modify: `server/src/modules/translation/service.rs`

- [ ] **Step 1: 添加 compute_glossary_version 函数**

在 `server/src/modules/translation/service.rs` 末尾添加：

```rust
pub async fn compute_glossary_version(
    pool: &SqlitePool,
    user_id: &str,
    novel_id: &str,
) -> i64 {
    let entries: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT source_term, target_term, term_type, novel_id FROM translation_glossary
         WHERE user_id = ? AND (novel_id = ? OR novel_id IS NULL)
         ORDER BY novel_id DESC, source_term",
    )
    .bind(user_id)
    .bind(novel_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    if entries.is_empty() {
        return 1;
    }

    let raw: String = entries
        .iter()
        .map(|(s, t, tt, nid)| format!("{}|{}|{}|{}", s, t, tt, nid.as_deref().unwrap_or("*")))
        .collect::<Vec<_>>()
        .join(";");

    let mut hasher = sha2::Sha256::new();
    hasher.update(raw.as_bytes());
    let hash = hex::encode(hasher.finalize());

    // Use first 8 chars of hex hash as version number
    i64::from_str_radix(&hash[..8], 16).unwrap_or(1)
}
```

- [ ] **Step 2: 在 translate 方法中使用真实版本号**

修改 `service.rs` 的 `translate` 方法中 `glossary_version` 的赋值：

```rust
// 替换: glossary_version: 1,
// 为:
glossary_version: compute_glossary_version(self.pool, user_id, &request.novel_id).await,
```

- [ ] **Step 3: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功

- [ ] **Step 4: 提交**

```bash
git add server/src/modules/translation/service.rs
git commit -m "feat(translation): compute glossary_version from actual entries instead of hardcoded 1"
```

---

## Task 9: 术语变更局部失效

**Files:**
- Modify: `server/src/modules/translation/cache.rs`
- Modify: `server/src/modules/translation/handlers.rs`

- [ ] **Step 1: 在 TranslationCache 中添加按 novel_id 批量失效方法**

在 `server/src/modules/translation/cache.rs` 的 `impl TranslationCache` 中添加：

```rust
pub async fn invalidate_by_novel(&self, novel_id: &str) -> Result<(), sqlx::Error> {
    // Invalidate L2 (SQLite) for this novel
    let now = chrono::Utc::now().timestamp();
    sqlx::query(
        "UPDATE translation_segments SET status = 'invalidated' WHERE novel_id = ? AND status = 'ready'",
    )
    .bind(novel_id)
    .execute(&self.pool)
    .await?;

    // Invalidate L1 (moka) — invalidate all entries since we can't filter by prefix in moka.
    // This is acceptable because glossary changes are infrequent.
    self.l1.invalidate_all().await;

    Ok(())
}

pub async fn invalidate_segment(
    &self,
    novel_id: &str,
    chapter_or_page_id: &str,
    range_start: i64,
    range_end: i64,
) -> Result<(), sqlx::Error> {
    // Invalidate specific segment in L2
    sqlx::query(
        "UPDATE translation_segments SET status = 'invalidated'
         WHERE novel_id = ? AND chapter_or_page_id = ? AND range_start = ? AND range_end = ? AND status = 'ready'",
    )
    .bind(novel_id)
    .bind(chapter_or_page_id)
    .bind(range_start)
    .bind(range_end)
    .execute(&self.pool)
    .await?;

    // L1: invalidate_all since moka doesn't support prefix-based invalidation
    self.l1.invalidate_all().await;

    Ok(())
}
```

- [ ] **Step 2: 在 glossary CRUD handler 中触发缓存失效**

修改 `server/src/modules/translation/handlers.rs` 中的 `create_glossary`、`update_glossary`、`delete_glossary`：

在 `create_glossary` 返回前、`update_glossary` 更新后、`delete_glossary` 删除后，添加缓存失效调用。

`create_glossary` —— 在 `execute` 之后、`SELECT` 之前添加：

```rust
// Invalidate cache for affected novel
if let Some(ref nid) = req.novel_id {
    state.translation_cache.invalidate_by_novel(nid).await?;
} else {
    // Global glossary change — invalidate all
    state.translation_cache.invalidate_by_novel("%").await.ok();
}
```

`update_glossary` —— 在 `UPDATE` 执行后添加类似逻辑：

```rust
if let Some(ref nid) = existing.novel_id {
    state.translation_cache.invalidate_by_novel(nid).await?;
} else {
    state.translation_cache.invalidate_by_novel("%").await.ok();
}
```

`delete_glossary` —— 在 `DELETE` 执行后，需要先查到 novel_id 再失效。修改为先查后删：

```rust
pub async fn delete_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(entry_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let existing: GlossaryEntry = sqlx::query_as("SELECT * FROM translation_glossary WHERE id = ? AND user_id = ?")
        .bind(&entry_id)
        .bind(&auth_user.user.id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound("glossary_entry_not_found".into()))?;

    sqlx::query("DELETE FROM translation_glossary WHERE id = ?")
        .bind(&entry_id)
        .execute(&state.pool)
        .await?;

    if let Some(ref nid) = existing.novel_id {
        state.translation_cache.invalidate_by_novel(nid).await?;
    } else {
        state.translation_cache.invalidate_by_novel("%").await.ok();
    }

    Ok(ApiResponse::success())
}
```

- [ ] **Step 3: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功

- [ ] **Step 4: 提交**

```bash
git add server/src/modules/translation/cache.rs server/src/modules/translation/handlers.rs
git commit -m "feat(translation): invalidate cache on glossary changes"
```

---

## Task 10: Retranslate 执行

**Files:**
- Modify: `server/src/modules/translation/handlers.rs`

- [ ] **Step 1: 实现 retranslate handler**

替换 Task 5 中的 `retranslate` 占位实现：

```rust
pub async fn retranslate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<RetranslateRequest>,
) -> AppResult<Response> {
    if req.segment_keys.len() > 50 {
        return Err(AppError::BadRequest("too_many_segments_max_50".into()));
    }

    let api_mode = "chat";
    let timeout = state.config.openai_timeout_seconds;
    let provider = OpenAIChatProvider::new(
        &state.config.openai_api_key,
        &state.config.openai_base_url,
        timeout,
    );
    let service = TranslationService::new(
        &state.pool,
        &state.translation_cache,
        &provider,
    );

    let mut results = Vec::with_capacity(req.segment_keys.len());

    for key in &req.segment_keys {
        // Invalidate specific segment cache
        state
            .translation_cache
            .invalidate_segment(&req.novel_id, &key.chapter_or_page_id, key.range_start, key.range_end)
            .await?;

        // Re-translate
        let instant_req = InstantTranslationRequest {
            novel_id: req.novel_id.clone(),
            chapter_or_page_id: key.chapter_or_page_id.clone(),
            range_start: key.range_start,
            range_end: key.range_end,
            source_text: String::new(), // Will be fetched from chapter content
            direction: req.target_lang.as_deref().map(|_| "src->dst".to_string()),
            provider: None,
            api_mode: Some(api_mode.to_string()),
            model: req.model.clone(),
        };

        // Fetch source text from chapter
        let chapter: Option<(String,)> = sqlx::query_as(
            "SELECT source_text FROM chapters_or_pages WHERE id = ?",
        )
        .bind(&key.chapter_or_page_id)
        .fetch_optional(&state.pool)
        .await?;

        let source_text = chapter
            .map(|(t,)| {
                let start = (key.range_start as usize).min(t.len());
                let end = (key.range_end as usize).min(t.len());
                t[start..end].to_string()
            })
            .unwrap_or_default();

        let mut instant_req = instant_req;
        instant_req.source_text = source_text;

        let result = service.translate(&instant_req, &auth_user.user.id).await?;

        results.push(RetranslateItem {
            chapter_or_page_id: key.chapter_or_page_id.clone(),
            range_start: key.range_start,
            range_end: key.range_end,
            translated_text: result.translated_text,
        });
    }

    Ok(ApiResponse::success_with(RetranslateResponse { results }))
}
```

- [ ] **Step 2: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功

- [ ] **Step 3: 提交**

```bash
git add server/src/modules/translation/handlers.rs
git commit -m "feat(translation): implement retranslate with per-segment cache invalidation"
```

---

## Task 11: 前端错误对象统一

**Files:**
- Modify: `web/src/api/client.ts`

- [ ] **Step 1: 统一错误拦截器**

修改 `web/src/api/client.ts`：

```typescript
import axios, { type AxiosError } from 'axios'

export interface ApiError {
  code: number
  message: string
  status: number
}

const apiClient = axios.create({
  baseURL: '/api/v1',
  withCredentials: true,
  headers: { 'Content-Type': 'application/json' },
})

apiClient.interceptors.response.use(
  (response) => {
    const body = response.data
    if (body && body.code !== undefined && body.code !== 0) {
      const err: ApiError = {
        code: body.code,
        message: body.message || 'Unknown error',
        status: response.status,
      }
      return Promise.reject(err)
    }
    response.data = body?.data ?? body
    return response
  },
  (error: AxiosError) => {
    const err: ApiError = (() => {
      if (error.response) {
        const body = error.response.data as Record<string, unknown> | undefined
        return {
          code: (body?.code as number) ?? error.response.status * 100,
          message: (body?.message as string) || error.message || 'Request failed',
          status: error.response.status,
        }
      }
      return {
        code: 0,
        message: '网络错误',
        status: 0,
      }
    })()

    if (err.status === 401) {
      const requestUrl = String(error.config?.url || '')
      const isSessionProbe = requestUrl.includes('/auth/session')
      const onAuthPage = window.location.pathname === '/login' || window.location.pathname === '/register'

      if (!isSessionProbe && !onAuthPage) {
        window.location.replace('/login')
      }
    }

    return Promise.reject(err)
  }
)

export default apiClient
```

- [ ] **Step 2: 更新页面 catch 分支（如有硬编码 e.response 访问）**

检查所有 Vue 页面的 catch 块，将 `e.response?.data?.message` 替换为 `e.message`（因为拦截器已统一输出 `ApiError`）。

需要搜索并更新：

Run: `cd web && grep -rn "e\.response\|err\.response\|error\.response" src/ --include="*.vue" --include="*.ts"`

逐个修复找到的文件，将错误消息读取改为 `e.message` 或 `(e as ApiError).message`。

- [ ] **Step 3: 验证**

Run: `cd web && npm run build`
Expected: 构建成功

- [ ] **Step 4: 提交**

```bash
git add web/src/api/client.ts web/src/
git commit -m "fix(web): unify error handling with structured ApiError in axios interceptor"
```

---

## Task 12: 注册开关联动

**Files:**
- Modify: `web/src/api/auth.ts`
- Modify: `web/src/stores/auth.ts`
- Modify: `web/src/router/index.ts`
- Modify: `web/src/pages/LoginPage.vue`

- [ ] **Step 1: 添加 getPublicConfig API**

修改 `web/src/api/auth.ts`，在 `authApi` 对象中添加：

```typescript
getPublicConfig() {
  return apiClient.get<{ registration_enabled: boolean }>('/auth/public-config')
},
```

- [ ] **Step 2: auth store 添加 registrationEnabled 状态**

修改 `web/src/stores/auth.ts`：

```typescript
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { authApi, type UserInfo } from '../api/auth'

export const useAuthStore = defineStore('auth', () => {
  const user = ref<UserInfo | null>(null)
  const loading = ref(false)
  const initialized = ref(false)
  const registrationEnabled = ref(true)
  let initPromise: Promise<void> | null = null

  async function init() {
    if (initialized.value) {
      return
    }
    if (initPromise) {
      return initPromise
    }

    initPromise = (async () => {
      try {
        const [sessionRes, configRes] = await Promise.all([
          authApi.getSession().catch(() => null),
          authApi.getPublicConfig().catch(() => null),
        ])
        if (sessionRes) {
          user.value = sessionRes.data.user
        }
        if (configRes) {
          registrationEnabled.value = configRes.data.registration_enabled
        }
      } catch {
        user.value = null
      } finally {
        initialized.value = true
        initPromise = null
      }
    })()

    return initPromise
  }

  async function login(email: string, password: string) {
    loading.value = true
    try {
      const res = await authApi.login(email, password)
      user.value = res.data.user
      initialized.value = true
    } finally {
      loading.value = false
    }
  }

  async function logout() {
    await authApi.logout()
    user.value = null
    initialized.value = true
  }

  const isLoggedIn = () => !!user.value

  return { user, loading, initialized, registrationEnabled, init, login, logout, isLoggedIn }
})
```

- [ ] **Step 3: 路由守卫注册页保护**

修改 `web/src/router/index.ts`，在 `beforeEach` 中添加注册页保护：

```typescript
router.beforeEach(async (to, _from, next) => {
  const { useAuthStore } = await import('../stores/auth')
  const auth = useAuthStore()

  if (!auth.initialized) {
    await auth.init()
  }

  if (to.meta.requiresAuth && !auth.user) {
    next({ name: 'login', query: { redirect: to.fullPath } })
  } else if (!to.meta.requiresAuth && auth.user && (to.name === 'login' || to.name === 'register')) {
    next({ name: 'library' })
  } else if (to.name === 'register' && !auth.registrationEnabled) {
    next({ name: 'login' })
  } else {
    next()
  }
})
```

- [ ] **Step 4: LoginPage 注册链接按开关显隐**

修改 `web/src/pages/LoginPage.vue`，找到注册链接部分，用 `v-if` 控制：

在 template 中的注册链接处添加条件：

```html
<router-link v-if="auth.registrationEnabled" to="/register">注册账号</router-link>
```

确保在组件 setup 中获取 auth store：

```typescript
const auth = useAuthStore()
```

- [ ] **Step 5: 验证**

Run: `cd web && npm run build`
Expected: 构建成功

- [ ] **Step 6: 提交**

```bash
git add web/src/
git commit -m "feat(web): respect registration switch from backend, hide register when disabled"
```

---

## Task 13: 断点续读偏移恢复

**Files:**
- Modify: `web/src/stores/reader.ts`

- [ ] **Step 1: 修改 resumeReading 恢复滚动偏移**

修改 `web/src/stores/reader.ts` 的 `resumeReading` 函数：

```typescript
async function resumeReading(id: string, novelTitle: string) {
  await loadToc(id, novelTitle)
  await loadProgress()
  const startIdx = progress.value?.chapter_or_page_idx ?? 0
  const savedOffset = progress.value?.offset_in_segment ?? 0
  await loadSegment(startIdx)

  // Restore scroll position after DOM update
  if (savedOffset > 0) {
    await nextTick()
    window.scrollTo(0, savedOffset)
  }
}
```

需要在文件顶部 import 中添加 `nextTick`：

```typescript
import { ref, nextTick } from 'vue'
```

- [ ] **Step 2: 验证**

Run: `cd web && npm run build`
Expected: 构建成功

- [ ] **Step 3: 提交**

```bash
git add web/src/stores/reader.ts
git commit -m "fix(web): restore scroll offset on resume reading"
```

---

## Task 14: 最终编译与集成验证

**Files:** 无新文件

- [ ] **Step 1: 后端完整编译**

Run: `cd server && cargo build`
Expected: 编译成功，无 error

- [ ] **Step 2: 前端完整构建**

Run: `cd web && npm run build`
Expected: 构建成功

- [ ] **Step 3: 后端现有测试通过**

Run: `cd server && cargo test`
Expected: 所有测试通过

- [ ] **Step 4: 提交最终状态（如有未提交修改）**

```bash
git status
# 确认无遗漏文件
```
