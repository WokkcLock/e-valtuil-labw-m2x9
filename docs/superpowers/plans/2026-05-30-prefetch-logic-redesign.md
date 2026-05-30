# Prefetch Logic Redesign Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace coarse-grained novel-level prefetch dedup with per-chapter `is_prefetch` tracking, ensuring each chapter is enqueued for prefetch at most once.

**Architecture:** Add `is_prefetch BOOLEAN` to `chapters` table and `all_prefetched BOOLEAN` to `novels` table. `trigger_prefetch` queries un-prefetched chapters within a sliding window (forward-first, backward backfill). Worker sets `all_prefetched` on novel when all chapters are covered. Existing retranslate path is untouched.

**Tech Stack:** Rust (Axum 0.8, Sea-ORM), SQLite (WAL), sqlx migrations

---

## File Structure

| File | Action | Purpose |
|------|--------|---------|
| `server/migrations/20260531000007_add_prefetch_tracking.sql` | Create | Add `is_prefetch` to chapters, `all_prefetched` to novels, backfill data |
| `server/src/entities/chapters.rs` | Modify | Add `is_prefetch` field to Model |
| `server/src/entities/novels.rs` | Modify | Add `all_prefetched` field to Model |
| `server/src/modules/reader/handlers.rs` | Modify | Rewrite `trigger_prefetch` with new logic |
| `server/src/modules/translation/jobs.rs` | Modify | Add `check_and_mark_all_prefetched` after job finalization |
| `server/src/modules/translation/handlers.rs` | Modify | Rewrite `prefetch_translate` with new logic |
| `server/src/modules/novel/handlers.rs` | Modify | Mark first chapter `is_prefetch = true` on upload |

---

### Task 1: Migration — Add `is_prefetch` and `all_prefetched` columns

**Files:**
- Create: `server/migrations/20260531000007_add_prefetch_tracking.sql`

- [ ] **Step 1: Write the migration SQL**

```sql
-- Add per-chapter prefetch tracking flag
ALTER TABLE chapters ADD COLUMN is_prefetch BOOLEAN NOT NULL DEFAULT FALSE;

-- Add novel-level completion flag (optimization to skip prefetch logic entirely)
ALTER TABLE novels ADD COLUMN all_prefetched BOOLEAN NOT NULL DEFAULT FALSE;

-- Backfill: chapters with existing ready translations count as already prefetched
UPDATE chapters SET is_prefetch = true
WHERE id IN (
    SELECT DISTINCT c.id FROM chapters c
    JOIN chapter_sections cs ON cs.chapter_id = c.id
    JOIN translation_results tr ON tr.section_id = cs.id AND tr.status = 'ready'
);

-- Backfill: novels where all chapters are prefetched
UPDATE novels SET all_prefetched = true
WHERE id IN (
    SELECT n.id FROM novels n
    JOIN chapters c ON c.novel_id = n.id
    GROUP BY n.id
    HAVING COUNT(*) = SUM(CASE WHEN c.is_prefetch THEN 1 ELSE 0 END)
);
```

- [ ] **Step 2: Verify migration runs**

Run: `cd server && cargo build`
Expected: Compiles successfully (sqlx includes the new migration in `migrate!` macro)

---

### Task 2: Entity updates — Add fields to Sea-ORM entities

**Files:**
- Modify: `server/src/entities/chapters.rs` (add `is_prefetch` field)
- Modify: `server/src/entities/novels.rs` (add `all_prefetched` field)

- [ ] **Step 1: Add `is_prefetch` to chapters entity**

In `server/src/entities/chapters.rs`, add the field to the Model struct after `source_text_scalar_count`:

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "chapters")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub novel_id: String,
    pub novel_index: i64,
    pub title: Option<String>,
    pub source_text: String,
    pub source_text_hash: String,
    pub source_text_scalar_count: i64,
    pub is_prefetch: bool,
}
```

- [ ] **Step 2: Add `all_prefetched` to novels entity**

In `server/src/entities/novels.rs`, add the field to the Model struct after `updated_at`:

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
    pub source_language: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub all_prefetched: bool,
}
```

- [ ] **Step 3: Verify compilation**

Run: `cd server && cargo build 2>&1`
Expected: Compile errors showing all ActiveModel construction sites that need `is_prefetch` / `all_prefetched` added. Note the exact files and locations — these are addressed in Tasks 3-6.

---

### Task 3: Rewrite `trigger_prefetch` in reader handlers

**Files:**
- Modify: `server/src/modules/reader/handlers.rs` (lines 171-233, the `trigger_prefetch` function)

This is the core logic change. Replace the entire `trigger_prefetch` function.

- [ ] **Step 1: Replace `trigger_prefetch` function**

The new function:
1. Checks `novel.all_prefetched` — skip if true
2. Queries un-prefetched chapters forward-first, backward backfill
3. If none found, marks `all_prefetched = true`
4. Marks candidates `is_prefetch = true` (UPDATE)
5. Creates the prefetch job
6. **Removes** the old active-job dedup check entirely

Replace the entire `trigger_prefetch` function (lines 171-233) with:

```rust
async fn trigger_prefetch(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
    current_chapter_index: i64,
    window: i32,
) -> Result<(), AppError> {
    use sea_orm::QueryOrder;
    use sea_orm::sea_query::Expr;

    // 1. 检查小说是否已全部预取完成
    let novel = entities::novels::Entity::find_by_id(novel_id)
        .one(db)
        .await?
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))?;

    if novel.all_prefetched {
        return Ok(());
    }

    // 2. 查询未预取的候选章节（向后优先）
    let window = window as i64;
    let forward: Vec<entities::chapters::Model> = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(novel_id))
        .filter(entities::chapters::Column::NovelIndex.gt(current_chapter_index))
        .filter(entities::chapters::Column::IsPrefetch.eq(false))
        .order_by_asc(entities::chapters::Column::NovelIndex)
        .limit(Some(window as u64))
        .all(db)
        .await?;

    let forward_count = forward.len() as i64;
    let remaining = window - forward_count;

    let backward: Vec<entities::chapters::Model> = if remaining > 0 {
        entities::chapters::Entity::find()
            .filter(entities::chapters::Column::NovelId.eq(novel_id))
            .filter(entities::chapters::Column::NovelIndex.lte(current_chapter_index))
            .filter(entities::chapters::Column::IsPrefetch.eq(false))
            .order_by_desc(entities::chapters::Column::NovelIndex)
            .limit(Some(remaining as u64))
            .all(db)
            .await?
    } else {
        Vec::new()
    };

    // 3. 合并候选（forward 保持正序在前，backward 反转后追加）
    let mut candidates = forward;
    let mut backward_ids: Vec<String> = backward.iter().map(|c| c.id.clone()).collect();
    backward_ids.reverse();
    let backward_sorted: Vec<entities::chapters::Model> = {
        let mut b = backward;
        b.reverse();
        b
    };
    candidates.extend(backward_sorted);

    if candidates.is_empty() {
        // 没有未预取的章节了，标记小说为全部预取完成
        entities::novels::Entity::update_many()
            .col_expr(
                entities::novels::Column::AllPrefetched,
                Expr::value(true),
            )
            .filter(entities::novels::Column::Id.eq(novel_id))
            .exec(db)
            .await?;
        return Ok(());
    }

    let target_ids: Vec<String> = candidates.iter().map(|c| c.id.clone()).collect();

    // 4. 标记候选章节为已入队预取
    entities::chapters::Entity::update_many()
        .col_expr(
            entities::chapters::Column::IsPrefetch,
            Expr::value(true),
        )
        .filter(entities::chapters::Column::Id.is_in(&target_ids))
        .exec(db)
        .await?;

    // 5. 创建 prefetch job
    let now = chrono::Utc::now().timestamp();
    let job = entities::translation_jobs::ActiveModel {
        id: Set(format!("tj_{}", Uuid::new_v4())),
        user_id: Set(user_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        status: Set("queued".to_string()),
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
    job.insert(db).await?;

    Ok(())
}
```

- [ ] **Step 2: Verify compilation**

Run: `cd server && cargo build 2>&1 | head -30`
Expected: May have errors in other files (novel/handlers.rs, translation/handlers.rs) for missing `is_prefetch` / `all_prefetched` in ActiveModel — these are fixed in Tasks 4-6.

Note: The unused import warning for `Condition` in `reader/handlers.rs` can be cleaned up now — remove it from the `use sea_orm::...` import at the top of the file if no other code in this file uses `Condition`.

---

### Task 4: Mark first chapter on novel upload

**Files:**
- Modify: `server/src/modules/novel/handlers.rs` (around lines 170-191)

- [ ] **Step 1: Add `is_prefetch = true` mark when uploading novel**

The upload handler creates a prefetch job for chapter 1. After creating the job, we also need to mark that chapter as `is_prefetch = true`.

In `server/src/modules/novel/handlers.rs`, after the job insert (after line 191 `job.insert(&state.db).await?;`), add:

```rust
        // Mark chapter 1 as prefetched
        entities::chapters::Entity::update_many()
            .col_expr(
                entities::chapters::Column::IsPrefetch,
                sea_orm::sea_query::Expr::value(true),
            )
            .filter(entities::chapters::Column::Id.eq(&first_chapter_id))
            .exec(&state.db)
            .await?;
```

This requires adding `use sea_orm::QueryUpdate;` (if not already imported) or using `sea_orm::sea_query::Expr` directly. Check existing imports at the top of the file — `sea_orm::sea_query::Expr` is the path needed for `Expr::value(true)`.

- [ ] **Step 2: Verify compilation**

Run: `cd server && cargo build 2>&1 | head -30`

---

### Task 5: Rewrite `prefetch_translate` handler (manual API)

**Files:**
- Modify: `server/src/modules/translation/handlers.rs` (lines 143-222, the `prefetch_translate` function)

- [ ] **Step 1: Replace `prefetch_translate` function**

Remove the active-job dedup check. Instead, query chapters in the requested range where `is_prefetch = false`, mark them, and create the job.

Replace the body of `prefetch_translate` (lines 143-222) with:

```rust
pub async fn prefetch_translate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<PrefetchRequest>,
) -> AppResult<Response> {
    let chapter_start = req.chapter_start_index.unwrap_or(0);
    let chapter_end = req.chapter_end_index.unwrap_or(-1);

    // 查询指定范围内未预取的章节
    let mut chapter_query = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&req.novel_id))
        .filter(entities::chapters::Column::IsPrefetch.eq(false));
    if chapter_start > 0 {
        chapter_query =
            chapter_query.filter(entities::chapters::Column::NovelIndex.gte(chapter_start));
    }
    if chapter_end >= 0 {
        chapter_query =
            chapter_query.filter(entities::chapters::Column::NovelIndex.lte(chapter_end));
    }
    let chapters = chapter_query
        .order_by_asc(entities::chapters::Column::NovelIndex)
        .all(&state.db)
        .await?;

    let target_ids: Vec<String> = chapters.into_iter().map(|c| c.id).collect();
    if target_ids.is_empty() {
        return Err(crate::error::AppError::BadRequest(
            "no_unprefetched_chapters_in_range".into(),
        ));
    }

    // 标记候选章节为已入队预取
    entities::chapters::Entity::update_many()
        .col_expr(
            entities::chapters::Column::IsPrefetch,
            sea_orm::sea_query::Expr::value(true),
        )
        .filter(entities::chapters::Column::Id.is_in(&target_ids))
        .exec(&state.db)
        .await?;

    // 创建 prefetch job
    let id = format!("tj_{}", uuid::Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();

    let active_model = entities::translation_jobs::ActiveModel {
        id: Set(id.clone()),
        user_id: Set(auth_user.user.id.clone()),
        novel_id: Set(req.novel_id.clone()),
        status: Set("queued".to_string()),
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
    active_model.insert(&state.db).await?;

    Ok(crate::error::ApiResponse::success_with(PrefetchResponse {
        job_id: id,
        status: "queued".to_string(),
    }))
}
```

Also clean up: remove `Condition` from imports in this file if no longer used elsewhere in the file (the `get_sections` function still uses `Condition`, so keep it).

- [ ] **Step 2: Verify compilation**

Run: `cd server && cargo build 2>&1 | head -30`

---

### Task 6: Add `all_prefetched` check in Worker after job finalization

**Files:**
- Modify: `server/src/modules/translation/jobs.rs` (in `finalize_job` function, after marking job as "done")

- [ ] **Step 1: Add helper function `check_and_mark_all_prefetched`**

Add this function at the end of `server/src/modules/translation/jobs.rs`, before the closing (the file doesn't have a module-level closing brace, so just append after the `recover_running_jobs` function):

```rust
/// Job 完成后检查小说是否所有章节都已预取，若是则标记 all_prefetched = true
async fn check_and_mark_all_prefetched(
    db: &DatabaseConnection,
    novel_id: &str,
) -> Result<(), sea_orm::DbErr> {
    let remaining = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(novel_id))
        .filter(entities::chapters::Column::IsPrefetch.eq(false))
        .count(db)
        .await?;

    if remaining == 0 {
        entities::novels::Entity::update_many()
            .col_expr(
                entities::novels::Column::AllPrefetched,
                Expr::value(true),
            )
            .filter(entities::novels::Column::Id.eq(novel_id))
            .exec(db)
            .await?;
        tracing::info!(novel = %novel_id, "all chapters prefetched");
    }

    Ok(())
}
```

Note: `Expr` is already imported at the top of `jobs.rs` via `use sea_orm::sea_query::Expr;`.

- [ ] **Step 2: Call `check_and_mark_all_prefetched` in `finalize_job` when job succeeds**

In the `finalize_job` function, after the line `finish_job(db, &job.id, "done", total, None, None).await?;` (line 564), add the call:

```rust
    if failed_ids.is_empty() {
        finish_job(db, &job.id, "done", total, None, None).await?;
        // 检查小说是否已全部预取完成
        check_and_mark_all_prefetched(db, &job.novel_id).await?;
        tracing::info!(
            // ... existing log ...
```

- [ ] **Step 3: Verify compilation**

Run: `cd server && cargo build 2>&1 | head -30`
Expected: Clean build (no errors)

---

### Task 7: Clean up unused imports

**Files:**
- Modify: `server/src/modules/reader/handlers.rs` — remove `Condition` from imports if no longer used
- Modify: `server/src/modules/translation/handlers.rs` — remove any now-unused imports from the old dedup code

- [ ] **Step 1: Check and clean `reader/handlers.rs` imports**

The old `trigger_prefetch` used `Condition` for the active-job dedup check. After the rewrite, `Condition` is no longer used in this file. Check the remaining functions — if nothing else uses `Condition`, remove it from the import.

In `server/src/modules/reader/handlers.rs`, the import on line 5 is:
```rust
use sea_orm::{
    ActiveValue::Set, ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
};
```

After removing `Condition` from `trigger_prefetch`, check if any other function in this file uses it. If not, change to:
```rust
use sea_orm::{
    ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
};
```

Also add `QuerySelect` to the import if the new `trigger_prefetch` uses `.limit()`:
```rust
use sea_orm::{
    ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect,
};
```

Also check if `sea_orm::sea_query::OnConflict` is still needed (used in `update_progress`). Keep it.

- [ ] **Step 2: Check and clean `translation/handlers.rs` imports**

The `Condition` import is still used by `get_sections` (line 447) and `batch_sections_status` (not directly). Keep `Condition` in this file.

Check if any imports became unused after removing the old dedup code from `prefetch_translate`. The removed code used:
- `Condition` — still used elsewhere in the file, keep
- `QueryOrder` — still used in `list_glossary`, keep
- `QuerySelect` — still used, keep

Likely no cleanup needed here.

- [ ] **Step 3: Final build check**

Run: `cd server && cargo build 2>&1`
Expected: Clean build with no errors. Warnings about unused imports should be addressed.

---

### Task 8: Integration test — verify end-to-end

- [ ] **Step 1: Run existing tests**

Run: `cd server && cargo test 2>&1`
Expected: All existing tests pass. No tests should be broken by adding new columns with defaults.

- [ ] **Step 2: Manual verification checklist**

Start the server and verify:

1. **Upload a new novel** — Chapter 1 should be marked `is_prefetch = true` and a prefetch job created
2. **Navigate to a chapter and update progress** — `trigger_prefetch` should create a job with un-prefetched chapters only
3. **Navigate again while job is running** — A second job should be created for different chapters (no global dedup block)
4. **Check logs** — No "already has active job" messages; instead see chapter selection logs
5. **After all chapters prefetched** — `all_prefetched` should be set to `true` on the novel; subsequent progress updates should skip prefetch entirely

- [ ] **Step 3: Commit**

```bash
git add server/migrations/20260531000007_add_prefetch_tracking.sql \
        server/src/entities/chapters.rs \
        server/src/entities/novels.rs \
        server/src/modules/reader/handlers.rs \
        server/src/modules/translation/jobs.rs \
        server/src/modules/translation/handlers.rs \
        server/src/modules/novel/handlers.rs
git commit -m "feat(translation): per-chapter prefetch tracking replaces novel-level dedup"
```
