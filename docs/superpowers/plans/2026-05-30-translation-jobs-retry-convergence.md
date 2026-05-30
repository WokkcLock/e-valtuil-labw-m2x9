# Translation Jobs Retry 收敛与字段规范化 — 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 字段重命名 + retry 收敛 + error_code 结构化 + chapter_idx 命名统一，使 Worker 重试时仅处理失败目标。

**Architecture:** 单次迁移 RENAME COLUMN 5 个字段，Entity/Models/Handlers/Worker 全链路更新字段名，job_kind 改为 `prefetch_chapters`，Worker 收集失败 ID 后原地替换 workset_json 实现收敛。

**Tech Stack:** Rust, Axum 0.8, Sea-ORM, SQLite, serde_json

---

## File Structure

| 文件 | 操作 | 职责 |
|------|------|------|
| `server/migrations/20260531000005_jobs_rename_for_retry_convergence.sql` | 创建 | 5 条 RENAME COLUMN |
| `server/src/entities/translation_jobs.rs` | 修改 | 实体字段重命名 |
| `server/src/modules/translation/models.rs` | 修改 | DTO 字段重命名 + JobStatusResponse 增强 + StaleSectionItem.chapter_idx → chapter_index |
| `server/src/modules/translation/handlers.rs` | 修改 | ActiveModel 字段名 + job_kind + stale_sections 局部变量 |
| `server/src/modules/translation/jobs.rs` | 修改 | Worker 重写：retry 收敛 + error_code + 字段名 |
| `server/src/modules/novel/handlers.rs` | 修改 | ActiveModel 字段名 + job_kind |
| `server/src/modules/reader/handlers.rs` | 修改 | ActiveModel 字段名 + job_kind |
| `server/src/modules/reader/models.rs` | 修改 | chapter_idx → chapter_index（DTO） |
| `server/src/modules/translation/service.rs` | 修改 | 局部变量 chapter_idx → chapter_index |
| `docs/database-erd.md` | 修改 | 更新字段名 |
| `CLAUDE.md` | 修改 | 更新 job_kind 和字段名引用 |

---

### Task 1: Database Migration

**Files:**
- Create: `server/migrations/20260531000005_jobs_rename_for_retry_convergence.sql`

- [ ] **Step 1: 创建迁移文件**

```sql
-- Rename translation_jobs fields for retry convergence and clarity
ALTER TABLE translation_jobs RENAME COLUMN target_ids_json TO workset_json;
ALTER TABLE translation_jobs RENAME COLUMN progress_total TO attempt_total;
ALTER TABLE translation_jobs RENAME COLUMN progress_done TO attempt_done;
ALTER TABLE translation_jobs RENAME COLUMN error_code TO last_error_code;
ALTER TABLE translation_jobs RENAME COLUMN error_message TO last_error_message;
```

- [ ] **Step 2: 验证文件存在**

Run: `ls -la server/migrations/20260531000005_jobs_rename_for_retry_convergence.sql`
Expected: 文件存在

---

### Task 2: Entity & Models Update

**Files:**
- Modify: `server/src/entities/translation_jobs.rs`
- Modify: `server/src/modules/translation/models.rs`

此任务重命名 Entity 字段并更新所有 DTO。Entity 字段名改后，所有 `ActiveModel` 构造点会编译失败——这是预期的，Task 3 修复。

- [ ] **Step 1: 更新 entity 字段名**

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
    pub last_error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub job_kind: String,
    pub workset_json: String,
    pub attempt_total: i64,
    pub attempt_done: i64,
    pub last_error_code: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 2: 更新 TranslationJob DTO 和 From impl**

在 `server/src/modules/translation/models.rs` 中，将 `TranslationJob` struct 和 `From` impl 替换为：

```rust
#[derive(Debug, Clone, Serialize)]
pub struct TranslationJob {
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub job_kind: String,
    pub workset_json: String,
    pub attempt_total: i64,
    pub attempt_done: i64,
    pub status: String,
    pub retry_count: i64,
    pub max_retries: i64,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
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
            workset_json: m.workset_json,
            attempt_total: m.attempt_total,
            attempt_done: m.attempt_done,
            status: m.status,
            retry_count: m.retry_count,
            max_retries: m.max_retries,
            last_error_code: m.last_error_code,
            last_error_message: m.last_error_message,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}
```

- [ ] **Step 3: 更新 JobStatusResponse**

将 `JobStatusResponse` struct 和 `From<TranslationJob>` impl 替换为：

```rust
#[derive(Debug, Serialize)]
pub struct JobStatusResponse {
    pub job_id: String,
    pub status: String,
    pub progress: f64,
    pub attempt_total: i64,
    pub attempt_done: i64,
    pub retry_count: i64,
    pub max_retries: i64,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<TranslationJob> for JobStatusResponse {
    fn from(j: TranslationJob) -> Self {
        let progress = if j.attempt_total > 0 {
            j.attempt_done as f64 / j.attempt_total as f64
        } else {
            0.0
        };
        Self {
            job_id: j.id,
            status: j.status,
            progress,
            attempt_total: j.attempt_total,
            attempt_done: j.attempt_done,
            retry_count: j.retry_count,
            max_retries: j.max_retries,
            last_error_code: j.last_error_code,
            last_error_message: j.last_error_message,
            created_at: j.created_at,
            updated_at: j.updated_at,
        }
    }
}
```

- [ ] **Step 4: 更新 StaleSectionItem 字段名**

在 `models.rs` 中，将 `StaleSectionItem.chapter_idx` 重命名为 `chapter_index`：

```rust
#[derive(Debug, Serialize)]
pub struct StaleSectionItem {
    pub section_id: String,
    pub chapter_id: String,
    pub chapter_index: i64,
    pub glossary_version: i64,
}
```

---

### Task 3: Handlers — ActiveModel 字段名 + job_kind 重命名

**Files:**
- Modify: `server/src/modules/translation/handlers.rs`
- Modify: `server/src/modules/novel/handlers.rs`
- Modify: `server/src/modules/reader/handlers.rs`

此任务更新所有 `translation_jobs::ActiveModel` 构造点，使用新字段名和 `prefetch_chapters`。

- [ ] **Step 1: 更新 translation/handlers.rs 中 prefetch_translate 的 ActiveModel**

将 `prefetch_translate` 函数中（约第 200-218 行）的 `ActiveModel` 构造替换为：

```rust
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
        last_error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        job_kind: Set("prefetch_chapters".to_string()),
        workset_json: Set(serde_json::to_string(&target_ids).unwrap()),
        attempt_total: Set(target_ids.len() as i64),
        attempt_done: Set(0),
        last_error_code: Set(None),
    };
```

同时将上方 `job_kind: Set("prefetch_chapter_range"` 改为 `job_kind: Set("prefetch_chapters"`。

- [ ] **Step 2: 更新 translation/handlers.rs 中 create_retranslate_job 的 ActiveModel**

将 `create_retranslate_job` 函数中（约第 375-393 行）的 `ActiveModel` 构造替换为：

```rust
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
        last_error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        job_kind: Set("retranslate_sections".to_string()),
        workset_json: Set(serde_json::to_string(&section_ids).unwrap()),
        attempt_total: Set(section_ids.len() as i64),
        attempt_done: Set(0),
        last_error_code: Set(None),
    };
```

- [ ] **Step 3: 更新 translation/handlers.rs 中 stale_sections 的 chapter_idx 局部变量**

在 `stale_sections` 函数中（约第 621-630 行），将：

```rust
            let chapter_idx = entities::chapters::Entity::find_by_id(&section.chapter_id)
                .one(&state.db)
                .await?
                .map(|c| c.novel_index)
                .unwrap_or(0);

            stale.push(StaleSectionItem {
                section_id: section.id,
                chapter_id: section.chapter_id,
                chapter_idx,
                glossary_version: seg.glossary_version,
            });
```

替换为：

```rust
            let chapter_index = entities::chapters::Entity::find_by_id(&section.chapter_id)
                .one(&state.db)
                .await?
                .map(|c| c.novel_index)
                .unwrap_or(0);

            stale.push(StaleSectionItem {
                section_id: section.id,
                chapter_id: section.chapter_id,
                chapter_index,
                glossary_version: seg.glossary_version,
            });
```

- [ ] **Step 4: 更新 novel/handlers.rs 中 upload 的 ActiveModel**

将 `upload_novel` 函数中（约第 175-194 行）的 `ActiveModel` 构造替换为：

```rust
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
            last_error_message: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            job_kind: Set("prefetch_chapters".to_string()),
            workset_json: Set(serde_json::to_string(&target_ids).unwrap()),
            attempt_total: Set(1),
            attempt_done: Set(0),
            last_error_code: Set(None),
        };
```

- [ ] **Step 5: 更新 reader/handlers.rs 中 trigger_prefetch 的 ActiveModel**

将 `trigger_prefetch` 函数中（约第 214-233 行）的 `ActiveModel` 构造替换为：

```rust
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
        last_error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        job_kind: Set("prefetch_chapters".to_string()),
        workset_json: Set(serde_json::to_string(&target_ids).unwrap()),
        attempt_total: Set(target_ids.len() as i64),
        attempt_done: Set(0),
        last_error_code: Set(None),
    };
```

---

### Task 4: Worker 逻辑重写 — Retry 收敛 + Error Code + 字段名

**Files:**
- Modify: `server/src/modules/translation/jobs.rs`

此任务重写 Worker：字段名更新、job_kind 更新、retry 收集失败 ID 并收敛、结构化 error_code。

- [ ] **Step 1: 更新 imports**

将文件顶部 imports 替换为：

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

（与之前相同，无需修改）

- [ ] **Step 2: 更新 poll_and_execute 中字段引用和 job_kind**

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

    // Parse workset
    let target_ids: Vec<String> = match serde_json::from_str(&job.workset_json) {
        Ok(ids) => ids,
        Err(e) => {
            tracing::error!(job = %job.id, "invalid workset_json: {:?}", e);
            finish_job(
                db, &job.id, "failed", 0,
                Some(&format!("invalid workset_json: {}", e)), Some("invalid_workset_json"),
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
        "prefetch_chapters" => {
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
                Some(&format!("unknown job_kind: {}", other)), Some("unknown_job_kind"),
            ).await?;
        }
    }

    Ok(())
}
```

- [ ] **Step 3: 重写 execute_prefetch_chapters（attempt_done 从 0 开始，收集 failed_ids）**

将 `execute_prefetch_chapters` 函数替换为：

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
    provider_cfg: &crate::config::LlmProviderConfig,
    max_concurrent: usize,
) -> Result<(), sea_orm::DbErr> {
    let total = chapter_ids.len() as i64;
    let mut attempt_done: i64 = 0;
    let mut failed_ids: Vec<String> = Vec::new();
    let mut last_error: Option<String> = None;

    for chapter_id in chapter_ids {
        let sections = entities::chapter_sections::Entity::find()
            .filter(entities::chapter_sections::Column::ChapterId.eq(chapter_id))
            .filter(entities::chapter_sections::Column::Status.eq("active"))
            .order_by_asc(entities::chapter_sections::Column::ChapterIndex)
            .all(db)
            .await?;

        let mut chapter_failed = false;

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
                            chapter_failed = true;
                            last_error = Some(format!("{:?}", e));
                            tracing::warn!("worker translate error for section {}: {:?}", sec_id, e);
                        }
                    }
                    Err(e) => {
                        chapter_failed = true;
                        last_error = Some(format!("task join error: {:?}", e));
                    }
                }
            }
        }

        if chapter_failed {
            failed_ids.push(chapter_id.clone());
        }

        attempt_done += 1;
        update_progress(db, &job.id, attempt_done).await?;

        tracing::debug!(
            job = %job.id,
            attempt_done,
            total,
            progress = format!("{:.0}%", attempt_done as f64 / total as f64 * 100.0),
            "chapter done",
        );
    }

    finalize_job(db, job, attempt_done, total, &failed_ids, last_error).await
}
```

- [ ] **Step 4: 重写 execute_retranslate_sections（attempt_done 从 0 开始，收集 failed_ids）**

将 `execute_retranslate_sections` 函数替换为：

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
    provider_cfg: &crate::config::LlmProviderConfig,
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
    let mut attempt_done: i64 = 0;
    let mut failed_ids: Vec<String> = Vec::new();
    let mut last_error: Option<String> = None;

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
                    failed_ids.push(sec_id.clone());
                    last_error = Some(format!("{:?}", e));
                    tracing::warn!("retranslate error for section {}: {:?}", sec_id, e);
                }
            }
            Err(e) => {
                failed_ids = section_ids.to_vec();
                last_error = Some(format!("task join error: {:?}", e));
            }
        }
        attempt_done += 1;
        update_progress(db, &job.id, attempt_done).await?;
    }

    finalize_job(db, job, attempt_done, total, &failed_ids, last_error).await
}
```

注意：retranslate 的 join error 保守策略下 `failed_ids = section_ids.to_vec()`（全量，不丢弃目标）。

- [ ] **Step 5: 替换 update_progress**

```rust
async fn update_progress(
    db: &DatabaseConnection,
    job_id: &str,
    attempt_done: i64,
) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::AttemptDone,
            Expr::value(attempt_done),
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

- [ ] **Step 6: 替换 finish_job（新字段名 + error_code 参数）**

```rust
async fn finish_job(
    db: &DatabaseConnection,
    job_id: &str,
    status: &str,
    attempt_done: i64,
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
            entities::translation_jobs::Column::AttemptDone,
            Expr::value(attempt_done),
        )
        .col_expr(
            entities::translation_jobs::Column::LastErrorMessage,
            Expr::value(error.map(|s| s.to_string())),
        )
        .col_expr(
            entities::translation_jobs::Column::LastErrorCode,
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

- [ ] **Step 7: 重写 finalize_job（retry 收敛：原地替换 workset_json）**

将 `finalize_job` 替换为（核心变更：接受 `failed_ids`，retry 时替换 workset）：

```rust
async fn finalize_job(
    db: &DatabaseConnection,
    job: &entities::translation_jobs::Model,
    attempt_done: i64,
    total: i64,
    failed_ids: &[String],
    last_error: Option<String>,
) -> Result<(), sea_orm::DbErr> {
    if failed_ids.is_empty() {
        finish_job(db, &job.id, "done", total, None, None).await?;
        tracing::info!(
            job = %job.id,
            kind = %job.job_kind,
            status = "done",
            attempt_done = total,
            total,
            "job finished",
        );
        return Ok(());
    }

    if job.retry_count < job.max_retries {
        let new_retry_count = job.retry_count + 1;
        let new_workset = serde_json::to_string(&failed_ids).unwrap();
        let new_attempt_total = failed_ids.len() as i64;
        let now = chrono::Utc::now().timestamp();

        entities::translation_jobs::Entity::update_many()
            .col_expr(
                entities::translation_jobs::Column::Status,
                Expr::value("retrying"),
            )
            .col_expr(
                entities::translation_jobs::Column::WorksetJson,
                Expr::value(new_workset),
            )
            .col_expr(
                entities::translation_jobs::Column::AttemptTotal,
                Expr::value(new_attempt_total),
            )
            .col_expr(
                entities::translation_jobs::Column::AttemptDone,
                Expr::value(0_i64),
            )
            .col_expr(
                entities::translation_jobs::Column::RetryCount,
                Expr::value(new_retry_count),
            )
            .col_expr(
                entities::translation_jobs::Column::LastErrorMessage,
                Expr::value(last_error.clone()),
            )
            .col_expr(
                entities::translation_jobs::Column::LastErrorCode,
                Expr::value("provider_request_failed"),
            )
            .col_expr(
                entities::translation_jobs::Column::UpdatedAt,
                Expr::value(now),
            )
            .filter(entities::translation_jobs::Column::Id.eq(&job.id))
            .exec(db)
            .await?;

        tracing::info!(
            job = %job.id,
            kind = %job.job_kind,
            status = "retrying",
            failed_count = failed_ids.len(),
            new_workset_size = new_attempt_total,
            retry_count = new_retry_count,
            "job retrying with converged workset",
        );
    } else {
        finish_job(
            db, &job.id, "failed", attempt_done,
            last_error.as_deref(), Some("retry_exhausted"),
        ).await?;
        tracing::info!(
            job = %job.id,
            kind = %job.job_kind,
            status = "failed",
            attempt_done,
            total,
            failed_count = failed_ids.len(),
            retry_count = job.retry_count,
            "job exhausted retries",
        );
    }

    Ok(())
}
```

- [ ] **Step 8: 删除 finish_job_with_retry 函数**

`finalize_job` 已直接使用 `update_many()` 实现重试逻辑，`finish_job_with_retry` 不再需要。删除整个 `finish_job_with_retry` 函数。

- [ ] **Step 9: 更新 recover_running_jobs**

将 `recover_running_jobs` 替换为：

```rust
async fn recover_running_jobs(db: &DatabaseConnection) {
    let now = chrono::Utc::now().timestamp();
    let result = entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Status,
            Expr::value("queued"),
        )
        .col_expr(
            entities::translation_jobs::Column::AttemptDone,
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

- [ ] **Step 10: 验证编译**

Run: `cd server && cargo build 2>&1`
Expected: 编译成功

Run: `cd server && cargo test 2>&1 | tail -15`
Expected: 所有测试通过

---

### Task 5: P2 命名统一 — chapter_idx 残留清理

**Files:**
- Modify: `server/src/modules/reader/models.rs`
- Modify: `server/src/modules/reader/handlers.rs`
- Modify: `server/src/modules/translation/service.rs`

- [ ] **Step 1: 更新 reader/models.rs DTO 字段**

将 `ProgressResponse.chapter_idx` 和 `UpdateProgressRequest.chapter_idx` 重命名为 `chapter_index`：

```rust
#[derive(Debug, Serialize)]
pub struct ProgressResponse {
    pub novel_id: String,
    pub chapter_index: i64,
    pub scroll_y: i64,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateProgressRequest {
    pub chapter_index: i64,
    pub scroll_y: i64,
}
```

- [ ] **Step 2: 更新 reader/handlers.rs 中引用**

将 `get_progress` 和 `update_progress` 函数中的 `chapter_idx` 引用替换：

在 `get_progress` 中（约第 92-98 行）：
- `chapter_idx: p.chapter_idx` → `chapter_index: p.chapter_idx`
- `chapter_idx: 0` → `chapter_index: 0`

在 `update_progress` 中（约第 119 行）：
- `chapter_idx: Set(req.chapter_idx)` → `chapter_idx: Set(req.chapter_index)`

在 `update_progress` 中（约第 144 行）：
- `let current_idx = req.chapter_idx;` → `let current_idx = req.chapter_index;`

注意：`reading_progress` 实体字段名仍然是 `chapter_idx`（DB 列未改），`Set` 那行写的是实体字段名不是 DTO 字段名，所以保持 `chapter_idx: Set(req.chapter_index)`。

- [ ] **Step 3: 更新 translation/service.rs 中局部变量**

将 `translation/service.rs` 中（约第 183-195 行）的 `chapter_idx` 局部变量重命名为 `chapter_index`：

```rust
            let chapter_index = match chapter {
                // ... 保持原有逻辑不变，只改变量名
            };
            if chapter_index == 0 {
                // ...
            }
            // ... 后续引用也改
```

- [ ] **Step 4: 验证编译**

Run: `cd server && cargo build 2>&1 | tail -5`
Expected: `Finished` 成功

---

### Task 6: 文档更新

**Files:**
- Modify: `docs/database-erd.md`
- Modify: `CLAUDE.md`

- [ ] **Step 1: 更新 database-erd.md 中 translation_jobs 字段名**

在 `docs/database-erd.md` 的 `### translation_jobs` 部分，更新字段定义：

```markdown
### translation_jobs
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7，前缀 `tj_` |
| user_id | TEXT | NOT NULL | 发起用户 |
| novel_id | TEXT | NOT NULL | 目标小说 |
| start_idx | INTEGER | NOT NULL | (旧字段) 保留过渡 |
| end_idx | INTEGER | NOT NULL | (旧字段) 保留过渡 |
| status | TEXT | NOT NULL DEFAULT 'queued' | queued/running/retrying/done/failed/cancelled |
| progress | REAL | NOT NULL DEFAULT 0.0 | (旧字段) 保留过渡 |
| retry_count | INTEGER | NOT NULL DEFAULT 0 | 已重试次数 |
| max_retries | INTEGER | NOT NULL DEFAULT 3 | 最大重试次数 |
| last_error_message | TEXT | | 人可读错误信息 |
| created_at | INTEGER | NOT NULL DEFAULT | |
| updated_at | INTEGER | NOT NULL DEFAULT | |
| job_kind | TEXT | NOT NULL DEFAULT 'prefetch_chapters' | 任务类型 |
| workset_json | TEXT | NOT NULL DEFAULT '[]' | 当前 attempt 待处理目标集（JSON 字符串数组） |
| attempt_total | INTEGER | NOT NULL DEFAULT 0 | 当前 attempt 目标总数 |
| attempt_done | INTEGER | NOT NULL DEFAULT 0 | 当前 attempt 已完成数 |
| last_error_code | TEXT | | 结构化错误码 |

**索引：** `idx_jobs_user_status (user_id, status, created_at DESC)`

**job_kind 语义：**
- `prefetch_chapters`：`workset_json` 存储 chapter_id 列表，Worker 按章节展开为 section 翻译
- `retranslate_sections`：`workset_json` 存储 section_id 列表，Worker 直接翻译指定 section

**进度计算：** 对外进度比例 = `attempt_done / attempt_total`（每轮 attempt 从 0 开始，应用层计算）

**Retry 收敛：** attempt 结束后，`workset_json` 原地替换为失败 ID 子集，`attempt_total` 同步更新，实现成本收敛
```

- [ ] **Step 2: 更新 CLAUDE.md 中 job_kind 和字段引用**

找到 `### Translation Job 状态机` 部分，将 job_kind 说明更新为：

```markdown
**任务类型（job_kind）：**
- `prefetch_chapters`：`workset_json` 存储 chapter_id 列表，Worker 按章节展开翻译
- `retranslate_sections`：`workset_json` 存储 section_id 列表，Worker 直接翻译指定 section

**进度追踪：** `attempt_done`/`attempt_total`（整型，每轮 attempt 从 0 开始），对外进度比例由 API 层计算。旧 `progress` (f64) 和 `start_idx/end_idx` 字段保留但不再被 Worker 使用。

**Retry 收敛：** attempt 结束后 `workset_json` 原地替换为失败子集，`attempt_total` 收缩，避免重试时重跑已成功目标。
```

同时更新 Worker 描述段落：

```markdown
Worker 每 2s 轮询 `queued/retrying` 状态的 job，解析 `workset_json`，按 `job_kind` 分支执行：`prefetch_chapters` 按章节展开 section 粒度并发翻译，`retranslate_sections` 直接翻译目标 section。attempt 结束后收集失败 ID，`workset_json` 原地替换为失败子集实现 retry 收敛。翻译结果写入双层缓存（L1 moka + L2 SQLite）。
```

- [ ] **Step 3: 最终验证**

Run: `cd server && cargo build 2>&1 | tail -5`
Expected: `Finished` 成功

Run: `cd server && cargo test 2>&1 | tail -10`
Expected: 所有测试通过
