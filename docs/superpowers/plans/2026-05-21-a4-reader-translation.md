# Plan A4: 阅读器与翻译模块 — 目录、段落、进度、即时翻译、缓存

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task.

**Goal:** 完成阅读器功能（目录、段落读取、进度保存）和翻译功能（即时翻译、L1/L2 缓存、Provider 适配器）。

**Architecture:** 阅读器直接从 SQLite 读取章节数据。翻译模块采用 Provider 适配器模式，通过 trait 抽象翻译接口，支持 OpenAI ChatCompletions 和 Responses API。双层缓存（L1 内存 LRU + L2 SQLite），缓存键基于内容哈希+模型+版本号。

**Tech Stack:** reqwest (HTTP) + sha2 (缓存键) + dashmap/moka (L1 缓存)

**Depends on:** Plan A1, A2, A3

---

## File Structure

```text
server/src/modules/
  reader/
    mod.rs                   # [创建]
    models.rs                # [创建] TocItem, Segment, Progress
    routes.rs                # [创建]
    handlers.rs              # [创建]
  translation/
    mod.rs                   # [创建]
    models.rs                # [创建] TranslationRequest/Response, CacheEntry
    routes.rs                # [创建]
    handlers.rs              # [创建]
    service.rs               # [创建] 翻译编排、上下文构建
    providers/
      mod.rs                 # [创建] trait TranslateProvider
      openai_chat.rs         # [创建] OpenAI ChatCompletions
      openai_responses.rs    # [创建] OpenAI Responses API
    cache.rs                 # [创建] L1/L2 双层缓存
```

---

### Task 1: Reader 数据模型

**Files:**
- Create: `server/src/modules/reader/mod.rs`
- Create: `server/src/modules/reader/models.rs`

- [ ] **Step 1: 创建 reader/mod.rs**

```rust
pub mod handlers;
pub mod models;
pub mod routes;
```

- [ ] **Step 2: 创建 reader/models.rs**

```rust
use serde::{Deserialize, Serialize};

// ── API response types ──

#[derive(Debug, Serialize)]
pub struct TocItem {
    pub idx: i64,
    pub title: Option<String>,
    pub char_count: i64,
}

#[derive(Debug, Serialize)]
pub struct TocResponse {
    pub items: Vec<TocItem>,
    pub total: i64,
}

#[derive(Debug, Serialize)]
pub struct SegmentResponse {
    pub id: String,
    pub idx: i64,
    pub title: Option<String>,
    pub source_text: String,
    pub char_count: i64,
    pub total_segments: i64,
}

#[derive(Debug, Serialize)]
pub struct ProgressResponse {
    pub novel_id: String,
    pub chapter_or_page_idx: i64,
    pub offset_in_segment: i64,
    pub updated_at: i64,
}

// ── API request types ──

#[derive(Debug, Deserialize)]
pub struct UpdateProgressRequest {
    pub chapter_or_page_idx: i64,
    pub offset_in_segment: i64,
}

#[derive(Debug, Deserialize)]
pub struct SegmentQuery {
    pub idx: Option<i64>,
}
```

- [ ] **Step 3: 更新 modules/mod.rs**

```rust
pub mod auth;
pub mod novel;
pub mod reader;
pub mod translation;
```

- [ ] **Step 4: 创建 translation/mod.rs 占位**

```rust
pub mod cache;
pub mod handlers;
pub mod models;
pub mod providers;
pub mod routes;
pub mod service;
```

- [ ] **Step 5: 验证编译（创建空的占位文件）**

为所有 translation 子模块创建空文件以通过编译：

```bash
touch server/src/modules/translation/{models,routes,handlers,service,cache}.rs
mkdir -p server/src/modules/translation/providers
touch server/src/modules/translation/providers/{mod,openai_chat,openai_responses}.rs
```

每个文件写入最小内容：

```rust
// placeholder — will be implemented in subsequent tasks
```

```bash
SESSION_SECRET=test-secret cargo build
```

- [ ] **Step 6: 提交**

```bash
git add server/src/modules/
git commit -m "feat(reader): add data models for TOC, segments, and progress"
```

---

### Task 2: Reader 处理器与路由

**Files:**
- Create: `server/src/modules/reader/handlers.rs`
- Create: `server/src/modules/reader/routes.rs`
- Modify: `server/src/app.rs`

- [ ] **Step 1: 创建 reader/handlers.rs**

```rust
use axum::extract::{Path as AxumPath, Query, State};
use axum::response::Response;
use uuid::Uuid;

use crate::error::{AppError, AppResult, ApiResponse};
use crate::modules::auth::middleware::AuthUser;
use crate::state::AppState;
use crate::modules::novel::models::Novel;

use super::models::*;

// ── Get Table of Contents ──

pub async fn get_toc(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

    let items: Vec<TocItem> = sqlx::query_as::<_, (i64, Option<String>, i64)>(
        "SELECT idx, title, char_count FROM chapters_or_pages
         WHERE novel_id = ? ORDER BY idx",
    )
    .bind(&novel_id)
    .fetch_all(&state.pool)
    .await?
    .into_iter()
    .map(|(idx, title, char_count)| TocItem { idx, title, char_count })
    .collect();

    let total = items.len() as i64;

    Ok(ApiResponse::success_with(TocResponse { items, total }))
}

// ── Get segment (chapter/page) ──

pub async fn get_segment(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    Query(query): Query<SegmentQuery>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

    let idx = query.idx.unwrap_or(0);

    let row = sqlx::query_as::<_, (String, i64, Option<String>, String, i64)>(
        "SELECT id, idx, title, source_text, char_count
         FROM chapters_or_pages WHERE novel_id = ? AND idx = ?",
    )
    .bind(&novel_id)
    .bind(idx)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("segment_not_found".into()))?;

    let (id, seg_idx, title, source_text, char_count) = row;

    // Get total count
    let total: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM chapters_or_pages WHERE novel_id = ?",
    )
    .bind(&novel_id)
    .fetch_one(&state.pool)
    .await?;

    Ok(ApiResponse::success_with(SegmentResponse {
        id,
        idx: seg_idx,
        title,
        source_text,
        char_count,
        total_segments: total.0,
    }))
}

// ── Get reading progress ──

pub async fn get_progress(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

    let progress = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT chapter_or_page_idx, offset_in_segment, updated_at
         FROM reading_progress WHERE user_id = ? AND novel_id = ?",
    )
    .bind(&auth_user.user.id)
    .bind(&novel_id)
    .fetch_optional(&state.pool)
    .await?;

    match progress {
        Some((idx, offset, updated_at)) => Ok(ApiResponse::success_with(ProgressResponse {
            novel_id,
            chapter_or_page_idx: idx,
            offset_in_segment: offset,
            updated_at,
        })),
        None => Ok(ApiResponse::success_with(serde_json::json!({
            "novel_id": novel_id,
            "chapter_or_page_idx": 0,
            "offset_in_segment": 0,
            "updated_at": null,
        }))),
    }
}

// ── Update reading progress ──

pub async fn update_progress(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    axum::Json(req): axum::Json<UpdateProgressRequest>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

    let now = chrono::Utc::now().timestamp();

    // Upsert progress
    sqlx::query(
        "INSERT INTO reading_progress (id, user_id, novel_id, chapter_or_page_idx, offset_in_segment, updated_at)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id, novel_id) DO UPDATE SET
            chapter_or_page_idx = excluded.chapter_or_page_idx,
            offset_in_segment = excluded.offset_in_segment,
            updated_at = excluded.updated_at",
    )
    .bind(format!("rp_{}", Uuid::now_v7()))
    .bind(&auth_user.user.id)
    .bind(&novel_id)
    .bind(req.chapter_or_page_idx)
    .bind(req.offset_in_segment)
    .bind(now)
    .execute(&state.pool)
    .await?;

    Ok(ApiResponse::success())
}

// ── Helper ──

async fn fetch_user_novel(
    pool: &sqlx::SqlitePool,
    user_id: &str,
    novel_id: &str,
) -> AppResult<Novel> {
    sqlx::query_as::<_, Novel>("SELECT * FROM novels WHERE id = ? AND user_id = ?")
        .bind(novel_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))
}
```

- [ ] **Step 2: 创建 reader/routes.rs**

```rust
use axum::routing::{get, put};
use axum::Router;

use crate::state::AppState;
use super::handlers;

pub fn reader_routes() -> Router<AppState> {
    Router::new()
        .route("/novels/{novel_id}/toc", get(handlers::get_toc))
        .route("/novels/{novel_id}/segments", get(handlers::get_segment))
        .route("/novels/{novel_id}/progress", get(handlers::get_progress))
        .route("/novels/{novel_id}/progress", put(handlers::update_progress))
}
```

- [ ] **Step 3: 更新 app.rs**

```rust
use crate::modules::reader::routes::reader_routes;

pub fn build_router(state: AppState) -> Router {
    let api_v1 = Router::new()
        .route("/health", get(health::health_check))
        .merge(auth_routes())
        .merge(novel_routes())
        .merge(reader_routes())
        .with_state(state.clone());

    Router::new()
        .nest("/api/v1", api_v1)
        .with_state(state)
}
```

- [ ] **Step 4: 验证编译**

```bash
SESSION_SECRET=test-secret cargo build
```

- [ ] **Step 5: 提交**

```bash
git add server/src/modules/reader/ server/src/app.rs
git commit -m "feat(reader): add TOC, segment reading, and progress endpoints"
```

---

### Task 3: 翻译数据模型

**Files:**
- Replace: `server/src/modules/translation/models.rs`

- [ ] **Step 1: 写入 translation/models.rs**

```rust
use serde::{Deserialize, Serialize};

// ── API request types ──

#[derive(Debug, Deserialize)]
pub struct InstantTranslationRequest {
    pub novel_id: String,
    pub chapter_or_page_id: String,
    pub range_start: i64,
    pub range_end: i64,
    pub source_text: String,
    pub direction: Option<String>,
    pub provider: Option<String>,
    pub api_mode: Option<String>,
    pub model: Option<String>,
}

// ── API response types ──

#[derive(Debug, Serialize)]
pub struct TranslationResponse {
    pub translated_text: String,
    pub cache_hit: bool,
    pub provider: String,
    pub model: String,
}

// ── Provider request/response ──

#[derive(Debug, Clone)]
pub struct ProviderRequest {
    pub source_text: String,
    pub direction: String,
    pub model: String,
    pub system_prompt: String,
    pub glossary_text: String,
    pub context_before: String,
}

#[derive(Debug, Clone)]
pub struct ProviderResponse {
    pub translated_text: String,
}

// ── Cache types ──

#[derive(Debug, Clone)]
pub struct CacheKey {
    pub novel_id: String,
    pub chapter_or_page_id: String,
    pub range_start: i64,
    pub range_end: i64,
    pub source_text_hash: String,
    pub model_provider: String,
    pub model_name: String,
    pub prompt_version: i64,
    pub glossary_version: i64,
    pub direction: String,
}

impl CacheKey {
    /// Compute the final SHA-256 cache key string
    pub fn compute_hash(&self) -> String {
        use sha2::{Digest, Sha256};
        let raw = format!(
            "{}/{}/{}/{}/{}/{}/{}/{}/{}/{}",
            self.novel_id,
            self.chapter_or_page_id,
            self.range_start,
            self.range_end,
            self.source_text_hash,
            self.model_provider,
            self.model_name,
            self.prompt_version,
            self.glossary_version,
            self.direction,
        );
        let mut hasher = Sha256::new();
        hasher.update(raw.as_bytes());
        hex::encode(hasher.finalize())
    }
}

// ── Database row for translation_segments ──

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TranslationSegment {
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
```

- [ ] **Step 2: 验证编译**

```bash
SESSION_SECRET=test-secret cargo build
```

- [ ] **Step 3: 提交**

```bash
git add server/src/modules/translation/models.rs
git commit -m "feat(translation): add translation data models, cache key, and provider types"
```

---

### Task 4: 翻译 Provider 适配器

**Files:**
- Replace: `server/src/modules/translation/providers/mod.rs`
- Replace: `server/src/modules/translation/providers/openai_chat.rs`
- Replace: `server/src/modules/translation/providers/openai_responses.rs`

- [ ] **Step 1: 创建 providers/mod.rs — 定义 trait**

```rust
use async_trait::async_trait;
use super::models::{ProviderRequest, ProviderResponse};

pub mod openai_chat;
pub mod openai_responses;

#[async_trait]
pub trait TranslateProvider: Send + Sync {
    /// Translate text using this provider
    async fn translate(&self, request: ProviderRequest) -> crate::error::AppResult<ProviderResponse>;

    /// Provider name for logging and cache keys
    fn name(&self) -> &str;
}
```

- [ ] **Step 2: 添加 async-trait 依赖**

在 `server/Cargo.toml` 的 `[dependencies]` 中添加：

```toml
async-trait = "0.1"
```

- [ ] **Step 3: 创建 providers/openai_chat.rs**

```rust
use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::error::AppError;
use super::{ProviderRequest, ProviderResponse, TranslateProvider};

#[derive(Debug, Clone)]
pub struct OpenAIChatProvider {
    client: Client,
    api_key: String,
    base_url: String,
    timeout: Duration,
}

impl OpenAIChatProvider {
    pub fn new(api_key: &str, base_url: &str, timeout_secs: u64) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .expect("failed to create HTTP client");

        Self {
            client,
            api_key: api_key.to_string(),
            base_url: base_url.to_string(),
            timeout: Duration::from_secs(timeout_secs),
        }
    }
}

#[derive(Serialize)]
struct ChatRequest {
    model: String,
    messages: Vec<ChatMessage>,
    temperature: f32,
}

#[derive(Serialize, Deserialize)]
struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessage,
}

#[async_trait]
impl TranslateProvider for OpenAIChatProvider {
    async fn translate(&self, request: ProviderRequest) -> crate::error::AppResult<ProviderResponse> {
        let mut messages = vec![
            ChatMessage {
                role: "system".into(),
                content: request.system_prompt,
            },
        ];

        if !request.glossary_text.is_empty() {
            messages.push(ChatMessage {
                role: "system".into(),
                content: format!("Glossary:\n{}", request.glossary_text),
            });
        }

        if !request.context_before.is_empty() {
            messages.push(ChatMessage {
                role: "assistant".into(),
                content: format!("Previous context:\n{}", request.context_before),
            });
        }

        messages.push(ChatMessage {
            role: "user".into(),
            content: format!(
                "Translate the following text (direction: {}):\n\n{}",
                request.direction, request.source_text
            ),
        });

        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .json(&ChatRequest {
                model: request.model,
                messages,
                temperature: 0.3,
            })
            .send()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("OpenAI request failed: {}", e)))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(AppError::Internal(anyhow::anyhow!(
                "OpenAI API error {}: {}",
                status,
                body
            )));
        }

        let chat_resp: ChatResponse = resp
            .json()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to parse OpenAI response: {}", e)))?;

        let translated_text = chat_resp
            .choices
            .first()
            .map(|c| c.message.content.clone())
            .unwrap_or_default();

        Ok(ProviderResponse { translated_text })
    }

    fn name(&self) -> &str {
        "openai_chat"
    }
}
```

- [ ] **Step 4: 创建 providers/openai_responses.rs**

```rust
use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::error::AppError;
use super::{ProviderRequest, ProviderResponse, TranslateProvider};

#[derive(Debug, Clone)]
pub struct OpenAIResponsesProvider {
    client: Client,
    api_key: String,
    base_url: String,
    timeout: Duration,
}

impl OpenAIResponsesProvider {
    pub fn new(api_key: &str, base_url: &str, timeout_secs: u64) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .expect("failed to create HTTP client");

        Self {
            client,
            api_key: api_key.to_string(),
            base_url: base_url.to_string(),
            timeout: Duration::from_secs(timeout_secs),
        }
    }
}

#[derive(Serialize)]
struct ResponsesRequest {
    model: String,
    input: String,
    instructions: String,
    temperature: f32,
}

#[derive(Deserialize)]
struct ResponsesApiResponse {
    output: Vec<OutputItem>,
}

#[derive(Deserialize)]
struct OutputItem {
    #[serde(rename = "type")]
    item_type: String,
    content: Option<Vec<ContentItem>>,
}

#[derive(Deserialize)]
struct ContentItem {
    text: Option<String>,
}

#[async_trait]
impl TranslateProvider for OpenAIResponsesProvider {
    async fn translate(&self, request: ProviderRequest) -> crate::error::AppResult<ProviderResponse> {
        let instructions = format!(
            "{}\n\n{}\n\nDirection: {}",
            request.system_prompt,
            if request.glossary_text.is_empty() {
                String::new()
            } else {
                format!("Glossary:\n{}", request.glossary_text)
            },
            request.direction,
        );

        let input = if request.context_before.is_empty() {
            request.source_text
        } else {
            format!(
                "Previous context:\n{}\n\nTranslate:\n{}",
                request.context_before, request.source_text
            )
        };

        let url = format!("{}/responses", self.base_url.trim_end_matches('/'));

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .json(&ResponsesRequest {
                model: request.model,
                input,
                instructions,
                temperature: 0.3,
            })
            .send()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("OpenAI Responses request failed: {}", e)))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(AppError::Internal(anyhow::anyhow!(
                "OpenAI Responses API error {}: {}",
                status,
                body
            )));
        }

        let api_resp: ResponsesApiResponse = resp
            .json()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to parse response: {}", e)))?;

        let translated_text = api_resp
            .output
            .iter()
            .find(|item| item.item_type == "message")
            .and_then(|item| item.content.as_ref())
            .and_then(|content| content.first())
            .and_then(|c| c.text.clone())
            .unwrap_or_default();

        Ok(ProviderResponse { translated_text })
    }

    fn name(&self) -> &str {
        "openai_responses"
    }
}
```

- [ ] **Step 5: 验证编译**

```bash
SESSION_SECRET=test-secret cargo build
```

- [ ] **Step 6: 提交**

```bash
git add server/src/modules/translation/providers/ server/Cargo.toml
git commit -m "feat(translation): add OpenAI ChatCompletions and Responses API providers"
```

---

### Task 5: L1/L2 双层缓存

**Files:**
- Replace: `server/src/modules/translation/cache.rs`

- [ ] **Step 1: 添加 moka 依赖**

在 `server/Cargo.toml` 的 `[dependencies]` 中添加：

```toml
moka = { version = "0.12", features = ["future"] }
```

- [ ] **Step 2: 写入 cache.rs**

```rust
use moka::future::Cache;
use sqlx::SqlitePool;
use std::sync::Arc;
use std::time::Duration;

use super::models::{CacheKey, TranslationSegment};

/// Two-layer translation cache: L1 (in-memory) + L2 (SQLite)
pub struct TranslationCache {
    l1: Cache<String, String>,
    pool: SqlitePool,
}

impl TranslationCache {
    pub fn new(pool: SqlitePool, capacity: usize, ttl_seconds: u64) -> Self {
        let l1 = Cache::builder()
            .max_capacity(capacity as u64)
            .time_to_live(Duration::from_secs(ttl_seconds))
            .build();

        Self { l1, pool }
    }

    /// Look up a translation in L1 then L2. Returns translated text if found.
    pub async fn get(&self, key: &CacheKey) -> Option<String> {
        let hash = key.compute_hash();

        // L1 check
        if let Some(text) = self.l1.get(&hash).await {
            return Some(text);
        }

        // L2 check
        let segment = sqlx::query_as::<_, TranslationSegment>(
            "SELECT * FROM translation_segments
             WHERE cache_key = ? AND status = 'ready'",
        )
        .bind(&hash)
        .fetch_optional(&self.pool)
        .await
        .ok()??;

        // Backfill L1
        self.l1.insert(hash, segment.translated_text.clone()).await;

        Some(segment.translated_text)
    }

    /// Write a translation to both L1 and L2
    pub async fn put(
        &self,
        key: &CacheKey,
        user_id: &str,
        translated_text: String,
    ) -> Result<(), sqlx::Error> {
        let hash = key.compute_hash();

        // Write to L1
        self.l1.insert(hash.clone(), translated_text.clone()).await;

        // Write to L2 (upsert)
        let id = format!("ts_{}", uuid::Uuid::now_v7());
        let now = chrono::Utc::now().timestamp();

        sqlx::query(
            "INSERT INTO translation_segments
             (id, user_id, novel_id, chapter_or_page_id, range_start, range_end,
              direction, model_provider, model_name, prompt_version, glossary_version,
              source_text_hash, translated_text, cache_key, status, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'ready', ?)
             ON CONFLICT(cache_key) DO UPDATE SET
                translated_text = excluded.translated_text,
                status = 'ready',
                prompt_version = excluded.prompt_version,
                glossary_version = excluded.glossary_version",
        )
        .bind(&id)
        .bind(user_id)
        .bind(&key.novel_id)
        .bind(&key.chapter_or_page_id)
        .bind(key.range_start)
        .bind(key.range_end)
        .bind(&key.direction)
        .bind(&key.model_provider)
        .bind(&key.model_name)
        .bind(key.prompt_version)
        .bind(key.glossary_version)
        .bind(&key.source_text_hash)
        .bind(&translated_text)
        .bind(&hash)
        .bind(now)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Invalidate a specific cache entry
    pub async fn invalidate(&self, key: &CacheKey) -> Result<(), sqlx::Error> {
        let hash = key.compute_hash();

        // Remove from L1
        self.l1.invalidate(&hash).await;

        // Mark as invalidated in L2
        sqlx::query("UPDATE translation_segments SET status = 'invalidated' WHERE cache_key = ?")
            .bind(&hash)
            .execute(&self.pool)
            .await?;

        Ok(())
    }
}
```

- [ ] **Step 3: 验证编译**

```bash
SESSION_SECRET=test-secret cargo build
```

- [ ] **Step 4: 提交**

```bash
git add server/src/modules/translation/cache.rs server/Cargo.toml
git commit -m "feat(translation): add L1/L2 two-layer cache with moka and SQLite"
```

---

### Task 6: 翻译服务（编排层）

**Files:**
- Replace: `server/src/modules/translation/service.rs`
- Modify: `server/src/state.rs` — 添加 cache 和 provider 到 AppState

- [ ] **Step 1: 写入 service.rs**

```rust
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

use crate::error::{AppError, AppResult};
use super::cache::TranslationCache;
use super::models::*;
use super::providers::TranslateProvider;

const PROMPT_VERSION: i64 = 1;
const SYSTEM_PROMPT: &str = r#"You are a professional literary translator. Translate the given text faithfully while preserving the style, tone, and nuance of the original work.

Rules:
1. Maintain the literary quality and flow of the original text.
2. Preserve formatting (paragraphs, dialogue markers).
3. Use the provided glossary for consistent terminology.
4. If uncertain about a term, use the most common translation.
5. Output ONLY the translated text, no explanations or notes."#;

pub struct TranslationService<'a> {
    pool: &'a SqlitePool,
    cache: &'a TranslationCache,
    provider: &'a dyn TranslateProvider,
}

impl<'a> TranslationService<'a> {
    pub fn new(
        pool: &'a SqlitePool,
        cache: &'a TranslationCache,
        provider: &'a dyn TranslateProvider,
    ) -> Self {
        Self { pool, cache, provider }
    }

    /// Translate text with L1/L2 cache lookup
    pub async fn translate(
        &self,
        request: &InstantTranslationRequest,
        user_id: &str,
    ) -> AppResult<TranslationResponse> {
        let source_hash = compute_source_hash(&request.source_text);
        let direction = request.direction.as_deref().unwrap_or("src->dst");
        let model = request.model.as_deref().unwrap_or("gpt-4.1-mini");
        let provider_name = self.provider.name();

        let cache_key = CacheKey {
            novel_id: request.novel_id.clone(),
            chapter_or_page_id: request.chapter_or_page_id.clone(),
            range_start: request.range_start,
            range_end: request.range_end,
            source_text_hash: source_hash.clone(),
            model_provider: provider_name.to_string(),
            model_name: model.to_string(),
            prompt_version: PROMPT_VERSION,
            glossary_version: 1,
            direction: direction.to_string(),
        };

        // Check cache
        if let Some(cached) = self.cache.get(&cache_key).await {
            return Ok(TranslationResponse {
                translated_text: cached,
                cache_hit: true,
                provider: provider_name.to_string(),
                model: model.to_string(),
            });
        }

        // Build context
        let glossary_text = self.build_glossary_text(user_id, &request.novel_id).await?;
        let context_before = self.build_context_before(
            &request.novel_id,
            &request.chapter_or_page_id,
            request.range_start,
        )
        .await?;

        let provider_request = ProviderRequest {
            source_text: request.source_text.clone(),
            direction: direction.to_string(),
            model: model.to_string(),
            system_prompt: SYSTEM_PROMPT.to_string(),
            glossary_text,
            context_before,
        };

        // Call provider with retry
        let provider_response = self.call_with_retry(provider_request).await?;

        // Store in cache
        self.cache
            .put(&cache_key, user_id, provider_response.translated_text.clone())
            .await
            .map_err(|e| AppError::Internal(e.into()))?;

        Ok(TranslationResponse {
            translated_text: provider_response.translated_text,
            cache_hit: false,
            provider: provider_name.to_string(),
            model: model.to_string(),
        })
    }

    async fn call_with_retry(&self, request: ProviderRequest) -> AppResult<ProviderResponse> {
        let mut attempts = 0;
        let max_attempts = 3;
        let mut delay = std::time::Duration::from_secs(1);

        loop {
            match self.provider.translate(request.clone()).await {
                Ok(resp) => return Ok(resp),
                Err(e) => {
                    attempts += 1;
                    if attempts >= max_attempts {
                        return Err(e);
                    }
                    tracing::warn!(
                        "translation attempt {} failed: {}, retrying in {:?}",
                        attempts,
                        e,
                        delay
                    );
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                }
            }
        }
    }

    async fn build_glossary_text(
        &self,
        user_id: &str,
        novel_id: &str,
    ) -> AppResult<String> {
        let entries: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT source_term, target_term, term_type FROM translation_glossary
             WHERE user_id = ? AND (novel_id = ? OR novel_id IS NULL)
             ORDER BY novel_id DESC",
        )
        .bind(user_id)
        .bind(novel_id)
        .fetch_all(self.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

        if entries.is_empty() {
            return Ok(String::new());
        }

        let lines: Vec<String> = entries
            .into_iter()
            .map(|(src, tgt, tt)| format!("- {} ({}) → {}", src, tt, tgt))
            .collect();

        Ok(lines.join("\n"))
    }

    async fn build_context_before(
        &self,
        novel_id: &str,
        chapter_id: &str,
        _range_start: i64,
    ) -> AppResult<String> {
        // Get the previous chapter's last segment as context
        let chapter: Option<(i64,)> =
            sqlx::query_as("SELECT idx FROM chapters_or_pages WHERE id = ?")
                .bind(chapter_id)
                .fetch_optional(self.pool)
                .await
                .map_err(|e| AppError::Internal(e.into()))?;

        let Some((idx,)) = chapter else {
            return Ok(String::new());
        };

        if idx == 0 {
            return Ok(String::new());
        }

        let prev: Option<(String,)> =
            sqlx::query_as("SELECT source_text FROM chapters_or_pages WHERE novel_id = ? AND idx = ?")
                .bind(novel_id)
                .bind(idx - 1)
                .fetch_optional(self.pool)
                .await
                .map_err(|e| AppError::Internal(e.into()))?;

        match prev {
            Some((text,)) => {
                // Take last 500 chars as context
                let start = text.len().saturating_sub(500);
                Ok(text[start..].to_string())
            }
            None => Ok(String::new()),
        }
    }
}

fn compute_source_hash(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}
```

- [ ] **Step 2: 更新 state.rs 添加 cache**

```rust
use crate::config::Config;
use crate::modules::translation::cache::TranslationCache;
use sqlx::SqlitePool;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub config: Arc<Config>,
    pub translation_cache: Arc<TranslationCache>,
}

impl AppState {
    pub fn new(pool: SqlitePool, config: Config) -> Self {
        let translation_cache = Arc::new(TranslationCache::new(
            pool.clone(),
            config.cache_l1_capacity,
            config.cache_l1_ttl_seconds,
        ));

        Self {
            pool,
            config: Arc::new(config),
            translation_cache,
        }
    }
}
```

- [ ] **Step 3: 验证编译**

```bash
SESSION_SECRET=test-secret cargo build
```

- [ ] **Step 4: 提交**

```bash
git add server/src/modules/translation/service.rs server/src/state.rs
git commit -m "feat(translation): add translation service with context engineering and retry"
```

---

### Task 7: 翻译请求处理器与路由

**Files:**
- Replace: `server/src/modules/translation/handlers.rs`
- Replace: `server/src/modules/translation/routes.rs`
- Modify: `server/src/app.rs`

- [ ] **Step 1: 写入 translation/handlers.rs**

```rust
use axum::extract::State;
use axum::response::Response;

use crate::error::{AppError, AppResult, ApiResponse};
use crate::modules::auth::middleware::AuthUser;
use crate::state::AppState;

use super::models::*;
use super::providers::openai_chat::OpenAIChatProvider;
use super::providers::openai_responses::OpenAIResponsesProvider;
use super::providers::TranslateProvider;
use super::service::TranslationService;

pub async fn instant_translate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<InstantTranslationRequest>,
) -> AppResult<Response> {
    let api_mode = req.api_mode.as_deref().unwrap_or("chat");
    let model = req.model.as_deref().unwrap_or(&state.config.openai_default_model);
    let timeout = state.config.openai_timeout_seconds;

    let result = if api_mode == "responses" {
        let provider = OpenAIResponsesProvider::new(
            &state.config.openai_api_key,
            &state.config.openai_base_url,
            timeout,
        );
        let service = TranslationService::new(
            &state.pool,
            &state.translation_cache,
            &provider,
        );
        service.translate(&req, &auth_user.user.id).await?
    } else {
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
        service.translate(&req, &auth_user.user.id).await?
    };

    Ok(ApiResponse::success_with(result))
}
```

- [ ] **Step 2: 写入 translation/routes.rs**

```rust
use axum::routing::post;
use axum::Router;

use crate::state::AppState;
use super::handlers;

pub fn translation_routes() -> Router<AppState> {
    Router::new()
        .route("/translation/instant", post(handlers::instant_translate))
}
```

- [ ] **Step 3: 更新 app.rs**

```rust
use crate::modules::translation::routes::translation_routes;

pub fn build_router(state: AppState) -> Router {
    let api_v1 = Router::new()
        .route("/health", get(health::health_check))
        .merge(auth_routes())
        .merge(novel_routes())
        .merge(reader_routes())
        .merge(translation_routes())
        .with_state(state.clone());

    Router::new()
        .nest("/api/v1", api_v1)
        .with_state(state)
}
```

- [ ] **Step 4: 验证编译**

```bash
SESSION_SECRET=test-secret cargo build
```

- [ ] **Step 5: 提交**

```bash
git add server/src/modules/translation/ server/src/app.rs
git commit -m "feat(translation): add instant translation endpoint with cache and provider selection"
```

---

## Self-Review 检查

1. **Spec 覆盖**: §5.4 阅读器 API (TOC/段/进度) ✓，§5.5 翻译 API (即时翻译) ✓，§6 翻译系统设计 ✓，§7 缓存策略 ✓
2. **Placeholder 扫描**: 无 TBD/TODO ✓
3. **类型一致性**: `CacheKey` 在 models/cache/service 中签名一致 ✓，`AppState.translation_cache` 在所有模块中可用 ✓，`ProviderRequest/Response` 在 providers 和 service 中一致 ✓
