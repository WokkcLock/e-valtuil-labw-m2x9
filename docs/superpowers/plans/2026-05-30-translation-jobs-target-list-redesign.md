# Translation Jobs Target List Redesign — 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 重构 translation_jobs 数据模型，用显式 `target_ids_json` + `job_kind` 替代 `start_idx/end_idx` 范围查询 + `error_message` retranslate hack。

**Architecture:** 单表 `translation_jobs` 新增 5 个字段（`job_kind`、`target_ids_json`、`progress_total`、`progress_done`、`error_code`），保留旧字段过渡。新增 `job_kind` 枚举区分 `prefetch_chapter_range`（目标为 chapter_id 列表）和 `retranslate_sections`（目标为 section_id 列表）。Worker 统一按 `target_ids_json` 执行，不再隐式推断。API 层 `PrefetchRequest` 的 `start_idx/end_idx` 重命名为 `chapter_start_index/chapter_end_index`。

**Tech Stack:** Rust, Axum 0.8, Sea-ORM, SQLite, serde_json

---

## File Structure

| 文件 | 操作 | 职责 |
|------|------|------|
| `server/migrations/20260531000004_jobs_add_target_list_fields.sql` | 创建 | 新增 5 列 |
| `server/src/entities/translation_jobs.rs` | 修改 | 实体新增 5 字段 |
| `server/src/modules/translation/models.rs` | 修改 | 更新 DTO（TranslationJob/PrefetchRequest/JobStatusResponse） |
| `server/src/modules/translation/handlers.rs` | 修改 | prefetch/retranslate handler 重写 |
| `server/src/modules/translation/jobs.rs` | 修改 | Worker 执行逻辑重写 |
| `server/src/modules/novel/handlers.rs` | 修改 | upload handler 的 job 创建 |
| `server/src/modules/reader/handlers.rs` | 修改 | trigger_prefetch 的 job 创建 |
| `docs/database-erd.md` | 修改 | 更新 translation_jobs 表结构 |

---

### Task 1: Database Migration

**Files:**
- Create: `server/migrations/20260531000004_jobs_add_target_list_fields.sql`

- [ ] **Step 1: 创建迁移文件**

```sql
-- Add target list fields to translation_jobs
ALTER TABLE translation_jobs ADD COLUMN job_kind TEXT NOT NULL DEFAULT 'prefetch_chapter_range';
ALTER TABLE translation_jobs ADD COLUMN target_ids_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE translation_jobs ADD COLUMN progress_total INTEGER NOT NULL DEFAULT 0;
ALTER TABLE translation_jobs ADD COLUMN progress_done INTEGER NOT NULL DEFAULT 0;
ALTER TABLE translation_jobs ADD COLUMN error_code TEXT;
```

- [ ] **Step 2: 验证文件存在**

Run: `ls -la server/migrations/20260531000004_jobs_add_target_list_fields.sql`

---

### Task 2: Entity & Models Update

**Files:**
- Modify: `server/src/entities/translation_jobs.rs`
- Modify: `server/src/modules/translation/models.rs`

- [ ] **Step 1: 更新 entity struct**

将 `server/src/entities/translation_jobs.rs` 整体替换为：

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "translation_jobs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub start_idx: i64,
    pub end_idx: i64,
    pub status: String,
    pub progress: f64,
    pub retry_count: i64,
    pub max_retries: i64,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub job_kind: String,
    pub target_ids_json: String,
    pub progress_total: i64,
    pub progress_done: i64,
    pub error_code: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 2: 更新 TranslationJob model 和 From impl**

在 `server/src/modules/translation/models.rs` 中，将 `TranslationJob` struct 和 `From<entities::translation_jobs::Model> for TranslationJob` impl 替换为：

```rust
#[derive(Debug, Clone, Serialize)]
pub struct TranslationJob {
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub job_kind: String,
    pub target_ids_json: String,
    pub progress_total: i64,
    pub progress_done: i64,
    pub status: String,
    pub retry_count: i64,
    pub max_retries: i64,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<entities::translation_jobs::Model> for TranslationJob {
    fn from(m: entities::translation_jobs::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            novel_id: m.novel_id,
            job_kind: m.job_kind,
            target_ids_json: m.target_ids_json,
            progress_total: m.progress_total,
            progress_done: m.progress_done,
            status: m.status,
            retry_count: m.retry_count,
            max_retries: m.max_retries,
            error_code: m.error_code,
            error_message: m.error_message,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}
```

- [ ] **Step 3: 重命名 PrefetchRequest 字段**

将 `PrefetchRequest` 中 `start_idx`/`end_idx` 重命名为 `chapter_start_index`/`chapter_end_index`：

```rust
#[derive(Debug, Deserialize)]
pub struct PrefetchRequest {
    pub novel_id: String,
    pub chapter_start_index: Option<i64>,
    pub chapter_end_index: Option<i64>,
    pub target_lang: Option<String>,
    pub model: Option<String>,
}
```

- [ ] **Step 4: 更新 JobStatusResponse 和 From impl**

替换 `JobStatusResponse` struct 及其 `From<TranslationJob>` impl：

```rust
#[derive(Debug, Serialize)]
pub struct JobStatusResponse {
    pub job_id: String,
    pub status: String,
    pub progress: f64,
    pub retry_count: i64,
    pub max_retries: i64,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<TranslationJob> for JobStatusResponse {
    fn from(j: TranslationJob) -> Self {
        let progress = if j.progress_total > 0 {
            j.progress_done as f64 / j.progress_total as f64
        } else {
            0.0
        };
        Self {
            job_id: j.id,
            status: j.status,
            progress,
            retry_count: j.retry_count,
            max_retries: j.max_retries,
            error_code: j.error_code,
            error_message: j.error_message,
            created_at: j.created_at,
            updated_at: j.updated_at,
        }
    }
}
```

---

### Task 3: Handlers — Prefetch & Retranslate

**Files:**
- Modify: `server/src/modules/translation/handlers.rs`

此任务更新所有 `translation_jobs::ActiveModel` 构造点（entity 新增字段后必须同步更新）。同时重写 prefetch 和 retranslate 逻辑。

- [ ] **Step 1: 更新 prefetch_translate handler**

将 `prefetch_translate` 函数替换为以下实现（解析 chapter 范围为 chapter_id 列表）：

```rust
pub async fn prefetch_translate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<PrefetchRequest>,
) -> AppResult<Response> {
    let chapter_start = req.chapter_start_index.unwrap_or(0);
    let chapter_end = req.chapter_end_index.unwrap_or(-1);

    // Check for existing queued/running job (dedup)
    let existing = entities::translation_jobs::Entity::find()
        .filter(entities::translation_jobs::Column::UserId.eq(&auth_user.user.id))
        .filter(entities::translation_jobs::Column::NovelId.eq(&req.novel_id))
        .filter(
            Condition::any()
                .add(entities::translation_jobs::Column::Status.eq("queued"))
                .add(entities::translation_jobs::Column::Status.eq("running"))
                .add(entities::translation_jobs::Column::Status.eq("retrying")),
        )
        .order_by_desc(entities::translation_jobs::Column::CreatedAt)
        .limit(1)
        .one(&state.db)
        .await?;

    if let Some(job) = existing {
        let job: TranslationJob = TranslationJob::from(job);
        return Ok(crate::error::ApiResponse::success_with(PrefetchResponse {
            job_id: job.id,
            status: job.status,
        }));
    }

    // Resolve chapter range to chapter IDs
    let mut chapter_query = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&req.novel_id));
    if chapter_start > 0 {
        chapter_query = chapter_query
            .filter(entities::chapters::Column::NovelIndex.gte(chapter_start));
    }
    if chapter_end >= 0 {
        chapter_query = chapter_query
            .filter(entities::chapters::Column::NovelIndex.lte(chapter_end));
    }
    let chapters = chapter_query
        .order_by_asc(entities::chapters::Column::NovelIndex)
        .all(&state.db)
        .await?;

    let target_ids: Vec<String> = chapters.into_iter().map(|c| c.id).collect();
    if target_ids.is_empty() {
        return Err(crate::error::AppError::BadRequest(
            "no_chapters_in_range".into(),
        ));
    }

    let id = format!("tj_{}", uuid::Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();

    let active_model = entities::translation_jobs::ActiveModel {
        id: Set(id.clone()),
        user_id: Set(auth_user.user.id.clone()),
        novel_id: Set(req.novel_id.clone()),
        start_idx: Set(chapter_start),
        end_idx: Set(chapter_end),
        status: Set("queued".to_string()),
        progress: Set(0.0),
        retry_count: Set(0),
        max_retries: Set(3),
        error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        job_kind: Set("prefetch_chapter_range".to_string()),
        target_ids_json: Set(serde_json::to_string(&target_ids).unwrap()),
        progress_total: Set(target_ids.len() as i64),
        progress_done: Set(0),
        error_code: Set(None),
    };
    active_model.insert(&state.db).await?;

    Ok(crate::error::ApiResponse::success_with(PrefetchResponse {
        job_id: id,
        status: "queued".to_string(),
    }))
}
```

- [ ] **Step 2: 更新 create_retranslate_job 函数**

将 `create_retranslate_job` 替换为（移除 `error_message` hack）：

```rust
async fn create_retranslate_job(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
    section_ids: &[String],
) -> AppResult<String> {
    let now = chrono::Utc::now().timestamp();
    let job_id = format!("tj_{}", uuid::Uuid::now_v7());

    let job = entities::translation_jobs::ActiveModel {
        id: Set(job_id.clone()),
        user_id: Set(user_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        start_idx: Set(0),
        end_idx: Set(-1),
        status: Set("queued".to_string()),
        progress: Set(0.0),
        retry_count: Set(0),
        max_retries: Set(3),
        error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        job_kind: Set("retranslate_sections".to_string()),
        target_ids_json: Set(serde_json::to_string(&section_ids).unwrap()),
        progress_total: Set(section_ids.len() as i64),
        progress_done: Set(0),
        error_code: Set(None),
    };
    job.insert(db)
        .await
        .map_err(|e| crate::error::AppError::Internal(e.into()))?;

    Ok(job_id)
}
```

- [ ] **Step 3: 验证 handlers.rs 编译（先不验证，等其他文件更新后一起验证）**

此时 `novel/handlers.rs` 和 `reader/handlers.rs` 中的 `ActiveModel` 构造尚未更新，编译会失败。这是预期的，Task 4 会修复。

---

### Task 4: Novel Upload & Reader Prefetch Job Creation

**Files:**
- Modify: `server/src/modules/novel/handlers.rs`（`upload_novel` 函数内的 job 创建部分）
- Modify: `server/src/modules/reader/handlers.rs`（`trigger_prefetch` 函数）

- [ ] **Step 1: 更新 upload_novel 中的 job 创建**

在 `server/src/modules/novel/handlers.rs` 中，找到 `// Auto-queue translation for chapter 1` 注释后的代码块（约第 171-188 行），替换为：

```rust
    // Auto-queue translation for chapter 1
    if !chapter_ids.is_empty() {
        let first_chapter_id = chapter_ids[0].clone();
        let target_ids = vec![first_chapter_id];
        let job_id = format!("tj_{}", Uuid::now_v7());
        let job = entities::translation_jobs::ActiveModel {
            id: Set(job_id),
            user_id: Set(auth_user.user.id.clone()),
            novel_id: Set(novel_id.clone()),
            start_idx: Set(0),
            end_idx: Set(0),
            status: Set("queued".to_string()),
            progress: Set(0.0),
            retry_count: Set(0),
            max_retries: Set(3),
            error_message: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            job_kind: Set("prefetch_chapter_range".to_string()),
            target_ids_json: Set(serde_json::to_string(&target_ids).unwrap()),
            progress_total: Set(1),
            progress_done: Set(0),
            error_code: Set(None),
        };
        job.insert(&state.db).await?;
    }
```

- [ ] **Step 2: 更新 trigger_prefetch 函数**

在 `server/src/modules/reader/handlers.rs` 中，将 `trigger_prefetch` 函数替换为：

```rust
async fn trigger_prefetch(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
    current_idx: i64,
    window: i32,
) -> Result<(), AppError> {
    use sea_orm::ActiveModelTrait;

    // Check for existing queued/running job
    let existing = entities::translation_jobs::Entity::find()
        .filter(entities::translation_jobs::Column::UserId.eq(user_id))
        .filter(entities::translation_jobs::Column::NovelId.eq(novel_id))
        .filter(
            Condition::any()
                .add(entities::translation_jobs::Column::Status.eq("queued"))
                .add(entities::translation_jobs::Column::Status.eq("running"))
                .add(entities::translation_jobs::Column::Status.eq("retrying")),
        )
        .one(db)
        .await?;

    if existing.is_some() {
        return Ok(());
    }

    // Resolve chapter range to IDs
    let start = current_idx + 1;
    let end = current_idx + window as i64;
    let chapters = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(novel_id))
        .filter(entities::chapters::Column::NovelIndex.gte(start))
        .filter(entities::chapters::Column::NovelIndex.lte(end))
        .order_by_asc(entities::chapters::Column::NovelIndex)
        .all(db)
        .await?;

    let target_ids: Vec<String> = chapters.into_iter().map(|c| c.id).collect();
    if target_ids.is_empty() {
        return Ok(());
    }

    let now = chrono::Utc::now().timestamp();
    let job = entities::translation_jobs::ActiveModel {
        id: Set(format!("tj_{}", Uuid::new_v4())),
        user_id: Set(user_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        start_idx: Set(start),
        end_idx: Set(end),
        status: Set("queued".to_string()),
        progress: Set(0.0),
        retry_count: Set(0),
        max_retries: Set(3),
        error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        job_kind: Set("prefetch_chapter_range".to_string()),
        target_ids_json: Set(serde_json::to_string(&target_ids).unwrap()),
        progress_total: Set(target_ids.len() as i64),
        progress_done: Set(0),
        error_code: Set(None),
    };
    job.insert(db).await?;

    Ok(())
}
```

- [ ] **Step 3: 验证编译**

Run: `cd server && cargo build 2>&1 | head -60`
Expected: 编译成功（可能有 warnings，但无 errors）

---

### Task 5: Worker Logic Rewrite

**Files:**
- Modify: `server/src/modules/translation/jobs.rs`

此任务重写 Worker 核心执行逻辑。统一按 `target_ids_json` + `job_kind` 执行，删除 `parse_retranslate_section_ids` hack。

- [ ] **Step 1: 更新文件顶部 imports**

将 `jobs.rs` 顶部的 import 替换为：

```rust
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::entities;
use crate::modules::translation::cache::TranslationCache;
use crate::modules::translation::providers::build_provider;
use crate::modules::translation::rate_limiter::SharedLlmRateLimiter;
use crate::modules::translation::service::TranslationService;
```

移除了 `std::collections::{HashSet, VecDeque}` 中的 `HashSet`（仅被 `parse_retranslate_section_ids` 使用）。保留 `VecDeque`（改用下一行的 `std::collections::VecDeque`）。

实际替换为：

```rust
use std::collections::VecDeque;

use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::entities;
use crate::modules::translation::cache::TranslationCache;
use crate::modules::translation::providers::build_provider;
use crate::modules::translation::rate_limiter::SharedLlmRateLimiter;
use crate::modules::translation::service::TranslationService;
```

- [ ] **Step 2: 删除 parse_retranslate_section_ids 函数**

删除整个 `parse_retranslate_section_ids` 函数（原第 183-197 行）。

- [ ] **Step 3: 重写 poll_and_execute 函数**

将 `poll_and_execute` 函数替换为：

```rust
async fn poll_and_execute(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    config: &Config,
    llm_limiter: &SharedLlmRateLimiter,
    queue: &JobQueue,
) -> Result<(), sea_orm::DbErr> {
    let job = match queue.claim_next(db).await? {
        Some(j) => j,
        None => return Ok(()),
    };

    tracing::info!(
        "worker claimed job {} (kind={}) for novel {}",
        job.id, job.job_kind, job.novel_id
    );

    // Parse target IDs
    let target_ids: Vec<String> = match serde_json::from_str(&job.target_ids_json) {
        Ok(ids) => ids,
        Err(e) => {
            tracing::error!(job = %job.id, "invalid target_ids_json: {:?}", e);
            finish_job(
                db, &job.id, "failed", 0,
                Some(&format!("invalid target_ids_json: {}", e)), None,
            ).await?;
            return Ok(());
        }
    };

    if target_ids.is_empty() {
        finish_job(db, &job.id, "done", 0, None, None).await?;
        return Ok(());
    }

    // Resolve source language
    let source_lang = match entities::novels::Entity::find_by_id(&job.novel_id)
        .one(db)
        .await?
    {
        Some(novel) => novel
            .source_language
            .unwrap_or_else(|| "auto-detect".to_string()),
        None => "auto-detect".to_string(),
    };

    let max_concurrent = config.prefetch_concurrency.max(1) as usize;
    let provider_cfg = config.active_provider().clone();
    let resolved_model = config.resolve_model_config(None);
    let model = resolved_model.model;
    let temperature = resolved_model.temperature;
    let target_lang = config.translation_target_language.clone();
    let extra_params = resolved_model.extra_params.clone();

    tracing::info!(
        job = %job.id,
        kind = %job.job_kind,
        target_count = target_ids.len(),
        source_lang = %source_lang,
        target_lang = %target_lang,
        model = %model,
        max_concurrent,
        "job execution started",
    );

    match job.job_kind.as_str() {
        "prefetch_chapter_range" => {
            execute_prefetch_chapters(
                db, cache, llm_limiter, &job, &target_ids, &source_lang,
                &target_lang, &model, temperature, &extra_params, &provider_cfg, max_concurrent,
            ).await?;
        }
        "retranslate_sections" => {
            execute_retranslate_sections(
                db, cache, llm_limiter, &job, &target_ids, &source_lang,
                &target_lang, &model, temperature, &extra_params, &provider_cfg, max_concurrent,
            ).await?;
        }
        other => {
            tracing::error!(job = %job.id, kind = %other, "unknown job_kind");
            finish_job(
                db, &job.id, "failed", 0,
                Some(&format!("unknown job_kind: {}", other)), None,
            ).await?;
        }
    }

    Ok(())
}
```

- [ ] **Step 4: 实现 execute_prefetch_chapters**

在 `poll_and_execute` 之后添加：

```rust
async fn execute_prefetch_chapters(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    llm_limiter: &SharedLlmRateLimiter,
    job: &entities::translation_jobs::Model,
    chapter_ids: &[String],
    source_lang: &str,
    target_lang: &str,
    model: &str,
    temperature: f32,
    extra_params: &serde_json::Value,
    provider_cfg: &crate::config::ProviderConfig,
    max_concurrent: usize,
) -> Result<(), sea_orm::DbErr> {
    let total = chapter_ids.len() as i64;
    let mut progress_done = job.progress_done;
    let mut last_error: Option<String> = None;
    let mut failed_count = 0usize;

    for chapter_id in chapter_ids {
        let sections = entities::chapter_sections::Entity::find()
            .filter(entities::chapter_sections::Column::ChapterId.eq(chapter_id))
            .filter(entities::chapter_sections::Column::Status.eq("active"))
            .order_by_asc(entities::chapter_sections::Column::ChapterIndex)
            .all(db)
            .await?;

        if !sections.is_empty() {
            let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(max_concurrent));
            let mut tasks = tokio::task::JoinSet::new();

            for sec in sections {
                let permit = semaphore.clone().acquire_owned().await.unwrap();
                let db_clone = db.clone();
                let cache_clone = cache.clone();
                let user_id = job.user_id.clone();
                let model = model.to_string();
                let provider_cfg = provider_cfg.clone();
                let temperature = temperature;
                let source_lang = source_lang.to_string();
                let target_lang = target_lang.to_string();
                let extra_params = extra_params.clone();
                let limiter_clone = llm_limiter.clone();

                tasks.spawn(async move {
                    let _permit = permit;
                    let provider = build_provider(&provider_cfg);
                    let service = TranslationService::new(&db_clone, &cache_clone, provider.as_ref())
                        .with_limiter(&limiter_clone);
                    let result = service
                        .translate_section(
                            &sec, &user_id, false, &model, temperature,
                            &source_lang, &target_lang, &extra_params,
                        )
                        .await;
                    (sec.id, result)
                });
            }

            while let Some(res) = tasks.join_next().await {
                match res {
                    Ok((sec_id, result)) => {
                        if let Err(e) = result {
                            failed_count += 1;
                            last_error = Some(format!("{:?}", e));
                            tracing::warn!("worker translate error for section {}: {:?}", sec_id, e);
                        }
                    }
                    Err(e) => {
                        failed_count += 1;
                        last_error = Some(format!("task join error: {:?}", e));
                    }
                }
            }
        }

        progress_done += 1;
        update_progress(db, &job.id, progress_done).await?;

        tracing::debug!(
            job = %job.id,
            progress_done,
            total,
            progress = format!("{:.0}%", progress_done as f64 / total as f64 * 100.0),
            "chapter done",
        );
    }

    finalize_job(db, job, progress_done, total, failed_count, last_error).await
}
```

- [ ] **Step 5: 实现 execute_retranslate_sections**

紧接其后添加：

```rust
async fn execute_retranslate_sections(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    llm_limiter: &SharedLlmRateLimiter,
    job: &entities::translation_jobs::Model,
    section_ids: &[String],
    source_lang: &str,
    target_lang: &str,
    model: &str,
    temperature: f32,
    extra_params: &serde_json::Value,
    provider_cfg: &crate::config::ProviderConfig,
    max_concurrent: usize,
) -> Result<(), sea_orm::DbErr> {
    let total = section_ids.len() as i64;

    let sections = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::NovelId.eq(&job.novel_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .filter(entities::chapter_sections::Column::Id.is_in(section_ids.iter().cloned()))
        .order_by_asc(entities::chapter_sections::Column::ChapterIndex)
        .all(db)
        .await?;

    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(max_concurrent));
    let mut tasks = tokio::task::JoinSet::new();
    let mut progress_done: i64 = 0;
    let mut last_error: Option<String> = None;
    let mut failed_count = 0usize;

    for sec in sections {
        let permit = semaphore.clone().acquire_owned().await.unwrap();
        let db_clone = db.clone();
        let cache_clone = cache.clone();
        let user_id = job.user_id.clone();
        let model = model.to_string();
        let provider_cfg = provider_cfg.clone();
        let temperature = temperature;
        let source_lang = source_lang.to_string();
        let target_lang = target_lang.to_string();
        let extra_params = extra_params.clone();
        let limiter_clone = llm_limiter.clone();

        tasks.spawn(async move {
            let _permit = permit;
            let provider = build_provider(&provider_cfg);
            let service = TranslationService::new(&db_clone, &cache_clone, provider.as_ref())
                .with_limiter(&limiter_clone);
            // force_refresh = true 确保 retranslate 绕过缓存
            let result = service
                .translate_section(
                    &sec, &user_id, true, &model, temperature,
                    &source_lang, &target_lang, &extra_params,
                )
                .await;
            (sec.id, result)
        });
    }

    while let Some(res) = tasks.join_next().await {
        match res {
            Ok((sec_id, result)) => {
                if let Err(e) = result {
                    failed_count += 1;
                    last_error = Some(format!("{:?}", e));
                    tracing::warn!("retranslate error for section {}: {:?}", sec_id, e);
                }
            }
            Err(e) => {
                failed_count += 1;
                last_error = Some(format!("task join error: {:?}", e));
            }
        }
        progress_done += 1;
        update_progress(db, &job.id, progress_done).await?;
    }

    finalize_job(db, job, progress_done, total, failed_count, last_error).await
}
```

注意：`retranslate_sections` 使用 `force_refresh = true`（第 4 个参数），确保绕过缓存重新翻译。

- [ ] **Step 6: 替换 update_progress 函数**

将 `update_progress` 替换为（使用 `progress_done` 代替 `progress` f64）：

```rust
async fn update_progress(
    db: &DatabaseConnection,
    job_id: &str,
    progress_done: i64,
) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::ProgressDone,
            Expr::value(progress_done),
        )
        .col_expr(
            entities::translation_jobs::Column::UpdatedAt,
            Expr::value(now),
        )
        .filter(entities::translation_jobs::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}
```

- [ ] **Step 7: 替换 finish_job 函数**

```rust
async fn finish_job(
    db: &DatabaseConnection,
    job_id: &str,
    status: &str,
    progress_done: i64,
    error: Option<&str>,
    error_code: Option<&str>,
) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Status,
            Expr::value(status),
        )
        .col_expr(
            entities::translation_jobs::Column::ProgressDone,
            Expr::value(progress_done),
        )
        .col_expr(
            entities::translation_jobs::Column::ErrorMessage,
            Expr::value(error.map(|s| s.to_string())),
        )
        .col_expr(
            entities::translation_jobs::Column::ErrorCode,
            Expr::value(error_code.map(|s| s.to_string())),
        )
        .col_expr(
            entities::translation_jobs::Column::UpdatedAt,
            Expr::value(now),
        )
        .filter(entities::translation_jobs::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}
```

- [ ] **Step 8: 添加 finalize_job 函数**

在 `finish_job` 之后添加：

```rust
/// 根据失败数和重试次数决定 job 最终状态。
async fn finalize_job(
    db: &DatabaseConnection,
    job: &entities::translation_jobs::Model,
    progress_done: i64,
    total: i64,
    failed_count: usize,
    last_error: Option<String>,
) -> Result<(), sea_orm::DbErr> {
    let (final_status, final_progress_done) = if failed_count == 0 {
        ("done", total)
    } else if job.retry_count < job.max_retries {
        ("retrying", progress_done)
    } else {
        ("failed", progress_done)
    };

    if final_status == "retrying" {
        let new_retry_count = job.retry_count + 1;
        finish_job_with_retry(
            db, &job.id, final_status, final_progress_done,
            last_error.as_deref(), new_retry_count,
        ).await?;
    } else {
        finish_job(
            db, &job.id, final_status, final_progress_done,
            last_error.as_deref(), None,
        ).await?;
    }

    tracing::info!(
        job = %job.id,
        kind = %job.job_kind,
        status = final_status,
        progress_done,
        total,
        failed_count,
        retry_count = if final_status == "retrying" { job.retry_count + 1 } else { job.retry_count },
        "job finished",
    );
    Ok(())
}
```

- [ ] **Step 9: 替换 finish_job_with_retry 函数**

```rust
async fn finish_job_with_retry(
    db: &DatabaseConnection,
    job_id: &str,
    status: &str,
    progress_done: i64,
    error: Option<&str>,
    retry_count: i64,
) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Status,
            Expr::value(status),
        )
        .col_expr(
            entities::translation_jobs::Column::ProgressDone,
            Expr::value(progress_done),
        )
        .col_expr(
            entities::translation_jobs::Column::ErrorMessage,
            Expr::value(error.map(|s| s.to_string())),
        )
        .col_expr(
            entities::translation_jobs::Column::RetryCount,
            Expr::value(retry_count),
        )
        .col_expr(
            entities::translation_jobs::Column::UpdatedAt,
            Expr::value(now),
        )
        .filter(entities::translation_jobs::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}
```

- [ ] **Step 10: 替换 recover_running_jobs 函数**

将 `progress` (f64) 更新改为 `progress_done` (i64)：

```rust
async fn recover_running_jobs(db: &DatabaseConnection) {
    let now = chrono::Utc::now().timestamp();
    let result = entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Status,
            Expr::value("queued"),
        )
        .col_expr(
            entities::translation_jobs::Column::ProgressDone,
            Expr::value(0_i64),
        )
        .col_expr(
            entities::translation_jobs::Column::UpdatedAt,
            Expr::value(now),
        )
        .filter(entities::translation_jobs::Column::Status.eq("running"))
        .exec(db)
        .await;

    match result {
        Ok(result) => {
            if result.rows_affected > 0 {
                tracing::info!(
                    "recovered {} running jobs back to queued",
                    result.rows_affected
                );
            }
        }
        Err(e) => tracing::error!("failed to recover jobs: {:?}", e),
    }
}
```

- [ ] **Step 11: 验证编译**

Run: `cd server && cargo build 2>&1 | head -60`
Expected: 编译成功

Run: `cd server && cargo test 2>&1 | tail -20`
Expected: 所有测试通过

---

### Task 6: Documentation Update

**Files:**
- Modify: `docs/database-erd.md`
- Modify: `CLAUDE.md`

- [ ] **Step 1: 更新 database-erd.md 中 translation_jobs 表定义**

在 `docs/database-erd.md` 中找到 `### translation_jobs` 部分，替换整个表定义为：

```markdown
### translation_jobs
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7，前缀 `tj_` |
| user_id | TEXT | NOT NULL | 发起用户 |
| novel_id | TEXT | NOT NULL | 目标小说 |
| start_idx | INTEGER | NOT NULL | (旧字段) 起始章节序号，保留过渡 |
| end_idx | INTEGER | NOT NULL | (旧字段) 结束章节序号，保留过渡 |
| status | TEXT | NOT NULL DEFAULT 'queued' | queued/running/retrying/done/failed/cancelled |
| progress | REAL | NOT NULL DEFAULT 0.0 | (旧字段) 完成进度，保留过渡 |
| retry_count | INTEGER | NOT NULL DEFAULT 0 | 已重试次数 |
| max_retries | INTEGER | NOT NULL DEFAULT 3 | 最大重试次数 |
| error_message | TEXT | | 错误信息（仅用于错误描述，禁止写入控制信息） |
| created_at | INTEGER | NOT NULL DEFAULT | |
| updated_at | INTEGER | NOT NULL DEFAULT | |
| job_kind | TEXT | NOT NULL DEFAULT 'prefetch_chapter_range' | 任务类型 |
| target_ids_json | TEXT | NOT NULL DEFAULT '[]' | 目标 ID 列表（JSON 数组字符串） |
| progress_total | INTEGER | NOT NULL DEFAULT 0 | 目标总数 |
| progress_done | INTEGER | NOT NULL DEFAULT 0 | 已处理目标数 |
| error_code | TEXT | | 错误码 |

**索引：** `idx_jobs_user_status (user_id, status, created_at DESC)`

**job_kind 语义：**
- `prefetch_chapter_range`：`target_ids_json` 存储 chapter_id 列表，Worker 按章节展开为 section 翻译
- `retranslate_sections`：`target_ids_json` 存储 section_id 列表，Worker 直接翻译指定 section

**进度计算：** 对外进度比例 = `progress_done / progress_total`（应用层计算，不存储）
```

- [ ] **Step 2: 更新 ER 图中 translation_jobs 部分**

在 ER 图文本中更新 `translation_jobs` 框的字段列表：

```
│               │        │  translation_jobs    │  │
│               │        │──────────────────────│  │
│               │        │ id (PK)              │  │
│               │        │ user_id              │  │
│               │        │ novel_id             │──┘
│               │        │ job_kind             │
│               │        │ target_ids_json      │
│               │        │ progress_total/done  │
│               │        │ status               │
│               │        │ error_message        │
│               │        │ error_code           │
│               │        │ created_at           │
│               │        │ updated_at           │
│               │        └──────────────────────┘
```

- [ ] **Step 3: 更新 CLAUDE.md 中 Translation Job 状态机部分**

找到 CLAUDE.md 中 `### Translation Job 状态机` 部分，追加以下说明：

```markdown
**任务类型（job_kind）：**
- `prefetch_chapter_range`：`target_ids_json` 存储 chapter_id 列表，Worker 按章节展开翻译
- `retranslate_sections`：`target_ids_json` 存储 section_id 列表，Worker 直接翻译指定 section

**进度追踪：** `progress_done`/`progress_total`（整型），对外进度比例由 API 层计算。旧 `progress` (f64) 和 `start_idx/end_idx` 字段保留但不再被 Worker 使用。
```

同时更新 CLAUDE.md 中 `### Translation Dispatch` 表格后的 Worker 描述段落，更新为：

```markdown
Worker 每 2s 轮询 `queued/retrying` 状态的 job，解析 `target_ids_json`，按 `job_kind` 分支执行：`prefetch_chapter_range` 按章节展开 section 粒度并发翻译，`retranslate_sections` 直接翻译目标 section。翻译结果写入双层缓存（L1 moka + L2 SQLite）。
```

- [ ] **Step 4: 最终验证**

Run: `cd server && cargo build 2>&1 | tail -5`
Expected: `Finished` 成功

Run: `cd server && cargo test 2>&1 | tail -5`
Expected: 所有测试通过
