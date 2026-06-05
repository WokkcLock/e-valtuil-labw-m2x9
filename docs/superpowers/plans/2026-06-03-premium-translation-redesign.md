# Premium Translation Redesign 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 库表改造 + Glossary 重设计 + 精翻骨架代码，保持现有边看边翻功能不受影响。

**Architecture:** 复用现有 translation_jobs 加 mode 字段区分两种模式。新建 glossary_entries 替代 translation_glossary，新增 prompt_hint/description/origin/status/priority 字段。精翻骨架为纯新增模块 premium/，不修改现有翻译流程。

**Tech Stack:** Rust, Axum, Sea-ORM, SQLite (sqlx migration)

---

### Task 1: 数据库 Migration

**Files:**
- Create: `server/migrations/20260603000001_premium_translation_redesign.sql`

- [ ] **Step 1: 创建 migration 文件**

```sql
-- novels: 精翻状态 + bootstrap 数据
ALTER TABLE novels ADD COLUMN premium_status TEXT;
ALTER TABLE novels ADD COLUMN bootstrap_data_json TEXT;

-- chapters: 章级精翻状态 + 摘要
ALTER TABLE chapters ADD COLUMN premium_status TEXT;
ALTER TABLE chapters ADD COLUMN summary TEXT;

-- translation_jobs: 翻译模式
ALTER TABLE translation_jobs ADD COLUMN mode TEXT NOT NULL DEFAULT 'fast';

-- 替代 translation_glossary 的新表
CREATE TABLE IF NOT EXISTS glossary_entries (
    id          TEXT PRIMARY KEY,
    user_id     TEXT NOT NULL,
    scope_type  TEXT NOT NULL DEFAULT 'novel',
    scope_id    TEXT,
    source_term TEXT,
    target_term TEXT,
    term_type   TEXT NOT NULL DEFAULT 'term',
    prompt_hint TEXT,
    description TEXT,
    status      TEXT NOT NULL DEFAULT 'approved',
    origin      TEXT NOT NULL DEFAULT 'user',
    priority    INTEGER NOT NULL DEFAULT 0,
    note        TEXT,
    created_at  INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at  INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_glossary_entries_user_scope
    ON glossary_entries(user_id, scope_type, scope_id);
CREATE INDEX IF NOT EXISTS idx_glossary_entries_status
    ON glossary_entries(status);

-- agent 术语提案表
CREATE TABLE IF NOT EXISTS glossary_proposals (
    id              TEXT PRIMARY KEY,
    novel_id        TEXT NOT NULL,
    chapter_id      TEXT,
    source_term     TEXT NOT NULL,
    proposed_target TEXT NOT NULL,
    term_type       TEXT NOT NULL DEFAULT 'term',
    origin          TEXT NOT NULL,
    reason          TEXT,
    status          TEXT NOT NULL DEFAULT 'pending',
    created_at      INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_glossary_proposals_novel_status
    ON glossary_proposals(novel_id, status);
```

- [ ] **Step 2: 验证 migration 文件语法**

Run: `cd server && cargo build 2>&1 | head -5`

Expected: 构建可能因 entity 字段缺失而报错，但 migration 本身无语法问题。

---

### Task 2: Entity 层更新

**Files:**
- Modify: `server/src/entities/novels.rs`
- Modify: `server/src/entities/chapters.rs`
- Modify: `server/src/entities/translation_jobs.rs`
- Create: `server/src/entities/glossary_entries.rs`
- Create: `server/src/entities/glossary_proposals.rs`
- Modify: `server/src/entities/mod.rs`

- [ ] **Step 1: 更新 novels entity**

修改 `server/src/entities/novels.rs`，在 `all_prefetched` 后新增两个字段：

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
    pub premium_status: Option<String>,
    pub bootstrap_data_json: Option<String>,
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
    #[sea_orm(has_many = "super::chapters::Entity")]
    Chapters,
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

impl Related<super::chapters::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Chapters.def()
    }
}

impl Related<super::reading_progress::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::ReadingProgress.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 2: 更新 chapters entity**

修改 `server/src/entities/chapters.rs`，在 `translated_title` 后新增两个字段：

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "chapters")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub novel_id: String,
    #[sea_orm(column_name = "idx")]
    pub chapter_idx: i64,
    pub title: Option<String>,
    pub source_text: String,
    pub source_text_hash: String,
    pub normalized_text: String,
    pub source_text_scalar_count: i64,
    pub is_prefetch: bool,
    pub translated_title: Option<String>,
    pub premium_status: Option<String>,
    pub summary: Option<String>,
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

- [ ] **Step 3: 更新 translation_jobs entity**

修改 `server/src/entities/translation_jobs.rs`，在 `last_error_code` 后新增 `mode` 字段：

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "translation_jobs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub status: String,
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
    pub mode: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 4: 创建 glossary_entries entity**

创建 `server/src/entities/glossary_entries.rs`：

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "glossary_entries")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub scope_type: String,
    pub scope_id: Option<String>,
    pub source_term: Option<String>,
    pub target_term: Option<String>,
    pub term_type: String,
    pub prompt_hint: Option<String>,
    pub description: Option<String>,
    pub status: String,
    pub origin: String,
    pub priority: i64,
    pub note: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 5: 创建 glossary_proposals entity**

创建 `server/src/entities/glossary_proposals.rs`：

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "glossary_proposals")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub novel_id: String,
    pub chapter_id: Option<String>,
    pub source_term: String,
    pub proposed_target: String,
    pub term_type: String,
    pub origin: String,
    pub reason: Option<String>,
    pub status: String,
    pub created_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 6: 注册新 entity 到 mod.rs**

修改 `server/src/entities/mod.rs`，添加两行模块声明：

在现有 `pub mod translation_glossary;` 之后添加：
```rust
pub mod glossary_entries;
pub mod glossary_proposals;
```

- [ ] **Step 7: 编译确认**

Run: `cd server && cargo build 2>&1 | head -20`

Expected: 可能因 handlers/models 中的 ActiveModel 构造缺少新字段而报错，这是预期的，将在后续 Task 中修复。

---

### Task 3: Glossary 模型层 + Prompt 渲染

**Files:**
- Modify: `server/src/modules/translation/models.rs`

- [ ] **Step 1: 添加新的 Glossary 数据模型和请求/响应类型**

在 `server/src/modules/translation/models.rs` 文件中：

1. 替换现有的 `GlossaryEntry` 结构体和 `From<entities::translation_glossary::Model>` 实现：

```rust
#[derive(Debug, Clone, Serialize)]
pub struct GlossaryEntry {
    pub id: String,
    pub user_id: String,
    pub scope_type: String,
    pub scope_id: Option<String>,
    pub source_term: Option<String>,
    pub target_term: Option<String>,
    pub term_type: String,
    pub prompt_hint: Option<String>,
    pub description: Option<String>,
    pub status: String,
    pub origin: String,
    pub priority: i64,
    pub note: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<entities::glossary_entries::Model> for GlossaryEntry {
    fn from(m: entities::glossary_entries::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            scope_type: m.scope_type,
            scope_id: m.scope_id,
            source_term: m.source_term,
            target_term: m.target_term,
            term_type: m.term_type,
            prompt_hint: m.prompt_hint,
            description: m.description,
            status: m.status,
            origin: m.origin,
            priority: m.priority,
            note: m.note,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}
```

2. 替换现有的 `CreateGlossaryRequest` 和 `UpdateGlossaryRequest`：

```rust
#[derive(Debug, Deserialize)]
pub struct CreateGlossaryRequest {
    pub scope_type: Option<String>,
    pub scope_id: Option<String>,
    pub source_term: Option<String>,
    pub target_term: Option<String>,
    pub term_type: Option<String>,
    pub prompt_hint: Option<String>,
    pub description: Option<String>,
    pub priority: Option<i64>,
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateGlossaryRequest {
    pub source_term: Option<String>,
    pub target_term: Option<String>,
    pub term_type: Option<String>,
    pub prompt_hint: Option<String>,
    pub description: Option<String>,
    pub priority: Option<i64>,
    pub note: Option<String>,
    pub status: Option<String>,
}
```

- [ ] **Step 2: 编译确认**

Run: `cd server && cargo build 2>&1 | head -10`

Expected: 会有错误（handlers 和 service 还在引用旧 entity），这是预期的。

---

### Task 4: Glossary Service 层迁移

**Files:**
- Modify: `server/src/modules/translation/service.rs`

- [ ] **Step 1: 更新 build_glossary_text 函数**

替换 `service.rs` 中的 `build_glossary_text` 函数。新版本从 `glossary_entries` 读取，支持 mode 过滤，使用 prompt 渲染逻辑：

```rust
pub async fn build_glossary_text(
    db: &DatabaseConnection,
    user_id: &str,
    novel_id: &str,
    premium_mode: bool,
) -> AppResult<String> {
    let mut query = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::UserId.eq(user_id))
        .filter(
            Condition::any()
                .add(entities::glossary_entries::Column::ScopeType.eq("global"))
                .add(
                    Condition::all()
                        .add(entities::glossary_entries::Column::ScopeType.eq("novel"))
                        .add(entities::glossary_entries::Column::ScopeId.eq(novel_id))
                ),
        )
        .filter(
            Condition::any()
                .add(entities::glossary_entries::Column::Status.eq("approved"))
                .add(entities::glossary_entries::Column::Status.eq("frozen")),
        );

    // fast mode only reads user-origin entries
    if !premium_mode {
        query = query.filter(entities::glossary_entries::Column::Origin.eq("user"));
    }

    let entries = query
        .order_by_desc(entities::glossary_entries::Column::Priority)
        .order_by_asc(entities::glossary_entries::Column::SourceTerm)
        .all(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    if entries.is_empty() {
        return Ok(String::new());
    }

    let lines: Vec<String> = entries.iter().map(render_prompt_hint).collect();
    Ok(lines.join("\n"))
}

fn render_prompt_hint(entry: &entities::glossary_entries::Model) -> String {
    if let Some(hint) = &entry.prompt_hint {
        return hint.clone();
    }
    let base = match (&entry.source_term, &entry.target_term) {
        (Some(s), Some(t)) => format!("{} → {}", s, t),
        (Some(s), None) => s.clone(),
        (None, Some(t)) => t.clone(),
        (None, None) => return String::new(),
    };
    match &entry.description {
        Some(desc) if !desc.is_empty() => format!("{} ({})", base, desc),
        _ => base,
    }
}
```

- [ ] **Step 2: 更新 compute_glossary_version 函数**

替换 `service.rs` 中的 `compute_glossary_version` 函数，改为读取 `glossary_entries`：

```rust
pub async fn compute_glossary_version(
    db: &DatabaseConnection,
    user_id: &str,
    novel_id: &str,
) -> i64 {
    let entries = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::UserId.eq(user_id))
        .filter(
            Condition::any()
                .add(entities::glossary_entries::Column::ScopeType.eq("global"))
                .add(
                    Condition::all()
                        .add(entities::glossary_entries::Column::ScopeType.eq("novel"))
                        .add(entities::glossary_entries::Column::ScopeId.eq(novel_id))
                ),
        )
        .filter(
            Condition::any()
                .add(entities::glossary_entries::Column::Status.eq("approved"))
                .add(entities::glossary_entries::Column::Status.eq("frozen")),
        )
        .order_by_desc(entities::glossary_entries::Column::Priority)
        .order_by_asc(entities::glossary_entries::Column::SourceTerm)
        .all(db)
        .await
        .unwrap_or_default();

    if entries.is_empty() {
        return 1;
    }

    let raw: String = entries
        .iter()
        .map(|e| {
            format!(
                "{}|{}|{}|{}|{}",
                e.source_term.as_deref().unwrap_or(""),
                e.target_term.as_deref().unwrap_or(""),
                e.term_type,
                e.scope_type,
                e.scope_id.as_deref().unwrap_or("*")
            )
        })
        .collect::<Vec<_>>()
        .join(";");

    let mut hasher = sha2::Sha256::new();
    hasher.update(raw.as_bytes());
    let hash = hex::encode(hasher.finalize());

    i64::from_str_radix(&hash[..8], 16).unwrap_or(1)
}
```

- [ ] **Step 3: 更新 TranslationService 中的 build_glossary_text 调用**

在 `TranslationService::translate_section` 中，`build_glossary_text` 调用需要传递 `premium_mode` 参数。

找到（约在 `translate_section` 方法中间）：
```rust
let glossary_text = self.build_glossary_text(user_id, &section.novel_id).await?;
```

替换为：
```rust
let glossary_text = self.build_glossary_text(user_id, &section.novel_id, false).await?;
```

同时更新 `TranslationService` 的 `build_glossary_text` 方法：
```rust
async fn build_glossary_text(&self, user_id: &str, novel_id: &str, premium_mode: bool) -> AppResult<String> {
    build_glossary_text(self.db, user_id, novel_id, premium_mode).await
}
```

- [ ] **Step 4: 编译确认**

Run: `cd server && cargo build 2>&1 | head -15`

---

### Task 5: Glossary Handlers 迁移

**Files:**
- Modify: `server/src/modules/translation/handlers.rs`

- [ ] **Step 1: 更新 list_glossary handler**

替换现有的 `list_glossary` 函数，改为查询 `glossary_entries`：

```rust
pub async fn list_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> AppResult<Response> {
    let novel_id = params.get("novel_id");

    let mut query = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::UserId.eq(&auth_user.user.id));

    if let Some(nid) = novel_id {
        query = query.filter(
            Condition::any()
                .add(entities::glossary_entries::Column::ScopeType.eq("global"))
                .add(
                    Condition::all()
                        .add(entities::glossary_entries::Column::ScopeType.eq("novel"))
                        .add(entities::glossary_entries::Column::ScopeId.eq(nid)),
                ),
        );
    }

    let entries: Vec<GlossaryEntry> = query
        .order_by_desc(entities::glossary_entries::Column::UpdatedAt)
        .all(&state.db)
        .await?
        .into_iter()
        .map(GlossaryEntry::from)
        .collect();

    Ok(crate::error::ApiResponse::success_with(entries))
}
```

- [ ] **Step 2: 更新 create_glossary handler**

替换现有的 `create_glossary` 函数：

```rust
pub async fn create_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<CreateGlossaryRequest>,
) -> AppResult<Response> {
    let id = format!("ge_{}", uuid::Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();
    let scope_type = req.scope_type.unwrap_or_else(|| "novel".to_string());
    let term_type = req.term_type.unwrap_or_else(|| "term".to_string());

    let active_model = entities::glossary_entries::ActiveModel {
        id: Set(id.clone()),
        user_id: Set(auth_user.user.id.clone()),
        scope_type: Set(scope_type),
        scope_id: Set(req.scope_id.clone()),
        source_term: Set(req.source_term.clone()),
        target_term: Set(req.target_term.clone()),
        term_type: Set(term_type),
        prompt_hint: Set(req.prompt_hint.clone()),
        description: Set(req.description.clone()),
        status: Set("approved".to_string()),
        origin: Set("user".to_string()),
        priority: Set(req.priority.unwrap_or(0)),
        note: Set(req.note.clone()),
        created_at: Set(now),
        updated_at: Set(now),
    };
    active_model.insert(&state.db).await?;

    let model = entities::glossary_entries::Entity::find_by_id(&id)
        .one(&state.db)
        .await?
        .unwrap();
    let entry = GlossaryEntry::from(model);

    Ok(crate::error::ApiResponse::success_with(entry))
}
```

- [ ] **Step 3: 更新 update_glossary handler**

替换现有的 `update_glossary` 函数：

```rust
pub async fn update_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(entry_id): axum::extract::Path<String>,
    axum::Json(req): axum::Json<UpdateGlossaryRequest>,
) -> AppResult<Response> {
    let existing = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::Id.eq(&entry_id))
        .filter(entities::glossary_entries::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("glossary_entry_not_found".into()))?;

    let now = chrono::Utc::now().timestamp();

    let mut active: entities::glossary_entries::ActiveModel = existing.into();
    if let Some(source) = req.source_term {
        active.source_term = Set(Some(source));
    }
    if let Some(target) = req.target_term {
        active.target_term = Set(Some(target));
    }
    if let Some(tt) = req.term_type {
        active.term_type = Set(tt);
    }
    if let Some(hint) = req.prompt_hint {
        active.prompt_hint = Set(Some(hint));
    }
    if let Some(desc) = req.description {
        active.description = Set(Some(desc));
    }
    if let Some(pri) = req.priority {
        active.priority = Set(pri);
    }
    if let Some(note) = req.note {
        active.note = Set(Some(note));
    }
    if let Some(status) = req.status {
        active.status = Set(status);
    }
    active.updated_at = Set(now);
    let updated = active.update(&state.db).await?;

    let entry = GlossaryEntry::from(updated);

    Ok(crate::error::ApiResponse::success_with(entry))
}
```

- [ ] **Step 4: 更新 delete_glossary handler**

替换现有的 `delete_glossary` 函数：

```rust
pub async fn delete_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(entry_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let _existing = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::Id.eq(&entry_id))
        .filter(entities::glossary_entries::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("glossary_entry_not_found".into()))?;

    entities::glossary_entries::Entity::delete_by_id(entry_id)
        .exec(&state.db)
        .await?;

    Ok(crate::error::ApiResponse::success())
}
```

- [ ] **Step 5: 更新 prefetch_translate 和 create_retranslate_job 中的 ActiveModel 构造**

在 `prefetch_translate` 中找到 translation_jobs::ActiveModel 的构造，添加 `mode` 字段：

```rust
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
        mode: Set("fast".to_string()),
    };
```

在 `create_retranslate_job` 中同样添加 `mode` 字段：

```rust
    let job = entities::translation_jobs::ActiveModel {
        id: Set(job_id.clone()),
        user_id: Set(user_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        status: Set("queued".to_string()),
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
        mode: Set("fast".to_string()),
    };
```

在 `upload_novel` (handlers.rs in novel module) 中的 translation_jobs ActiveModel 同样需要加 `mode` 字段。但那个文件在 `novel/handlers.rs`，这里也需要更新。找到 `novel/handlers.rs` 中的 translation_jobs ActiveModel 构造（约在第178-193行），添加 `mode: Set("fast".to_string()),`。

- [ ] **Step 6: 编译确认**

Run: `cd server && cargo build 2>&1 | head -15`

---

### Task 6: 精翻骨架代码

**Files:**
- Create: `server/src/modules/translation/premium/mod.rs`
- Create: `server/src/modules/translation/premium/agents.rs`
- Create: `server/src/modules/translation/premium/context.rs`
- Create: `server/src/modules/translation/premium/orchestrator.rs`
- Modify: `server/src/modules/translation/mod.rs`

- [ ] **Step 1: 创建 premium/agents.rs**

```rust
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use crate::error::AppResult;

/// Agent 上下文：每次 agent 调用接收的输入
#[derive(Debug, Clone)]
pub struct AgentContext {
    pub prompt: String,
    pub metadata: serde_json::Value,
}

/// Agent 输出：每次 agent 调用产生的结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentOutput {
    pub content: String,
    pub metadata: serde_json::Value,
}

/// 固定职责 agent trait。所有精翻 agent 实现此 trait。
#[async_trait]
pub trait TranslationAgent: Send + Sync {
    async fn run(&self, ctx: &AgentContext) -> AppResult<AgentOutput>;
    fn role(&self) -> &str;
}

/// chunk 翻译 agent（骨架）
pub struct TranslatorAgent;

#[async_trait]
impl TranslationAgent for TranslatorAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("TranslatorAgent: 调用 LLM 翻译 chunk")
    }
    fn role(&self) -> &str { "translator" }
}

/// QA 检查 agent（骨架，程序优先）
pub struct QaAgent;

#[async_trait]
impl TranslationAgent for QaAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("QaAgent: 检查段落数/schema/术语/引号/长度/漏译")
    }
    fn role(&self) -> &str { "qa" }
}

/// 修复 agent（骨架）
pub struct RepairAgent;

#[async_trait]
impl TranslationAgent for RepairAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("RepairAgent: QA 失败时定向修复")
    }
    fn role(&self) -> &str { "repair" }
}

/// 章级审校 agent（骨架）
pub struct ReviewerAgent;

#[async_trait]
impl TranslationAgent for ReviewerAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("ReviewerAgent: 整章人称/称谓/口吻/专名一致性审校")
    }
    fn role(&self) -> &str { "reviewer" }
}

/// 术语裁决 agent（骨架）
pub struct GlossaryCuratorAgent;

#[async_trait]
impl TranslationAgent for GlossaryCuratorAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("GlossaryCuratorAgent: 章内术语提案裁决")
    }
    fn role(&self) -> &str { "glossary_curator" }
}

/// 全书 bootstrap agent（骨架）
pub struct BootstrapAgent;

#[async_trait]
impl TranslationAgent for BootstrapAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("BootstrapAgent: 扫全书抽人物表/专名表/文风/摘要")
    }
    fn role(&self) -> &str { "bootstrap" }
}
```

- [ ] **Step 2: 创建 premium/context.rs**

```rust
use sea_orm::DatabaseConnection;
use crate::error::AppResult;

/// 4 层上下文构建器
pub struct ContextBuilder {
    db: DatabaseConnection,
}

impl ContextBuilder {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// 层1：全书稳定前缀
    /// system instructions + style_guide + frozen glossary + character_bible
    pub async fn build_book_prefix(&self, _novel_id: &str) -> AppResult<String> {
        todo!("build_book_prefix: 从 novels.bootstrap_data_json + glossary_entries 读取")
    }

    /// 层2：章节稳定前缀
    /// chapter summary + POV + 章节 glossary 子集
    pub async fn build_chapter_prefix(&self, _chapter_id: &str) -> AppResult<String> {
        todo!("build_chapter_prefix: 从 chapters.summary + glossary_entries(scope=chapter) 读取")
    }

    /// 层3：chunk 动态上下文
    /// 左2段已译 + 当前 chunk 原文 + 右1段原文
    pub async fn build_chunk_context(
        &self,
        _section_ids: &[&str],
        _left_translated_count: usize,
        _right_original_count: usize,
    ) -> AppResult<String> {
        todo!("build_chunk_context: 动态拼装 chunk 级上下文")
    }

    /// 层4：修正信息（仅 repair 时附加）
    pub fn build_repair_context(&self, qa_failure: &str) -> String {
        format!("Previous translation failed QA:\n{}", qa_failure)
    }
}
```

- [ ] **Step 3: 创建 premium/orchestrator.rs**

```rust
use sea_orm::DatabaseConnection;
use crate::error::AppResult;
use super::agents::TranslationAgent;
use super::context::ContextBuilder;

/// 逐章编排器
pub struct Orchestrator {
    db: DatabaseConnection,
}

impl Orchestrator {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// 逐章翻译主循环
    pub async fn run_chapter_loop(&self, novel_id: &str) -> AppResult<()> {
        let _chapters = self.load_chapters_in_order(novel_id).await?;

        // for chapter in chapters:
        //     self.process_chapter(&chapter).await?;

        todo!("run_chapter_loop: 逐章串行处理")
    }

    /// 单章处理流程
    async fn process_chapter(&self, _chapter_id: &str) -> AppResult<()> {
        // 1. context_builder.build_chapter_prefix(chapter_id)
        // 2. for each chunk (2-4 sections, 运行时分组):
        //    a. context_builder.build_chunk_context(section_ids, 2, 1)
        //    b. translator.run(ctx)
        //    c. qa.run(ctx)
        //    d. if failed: repair.run(ctx)
        //    e. commit section drafts to translation_results
        // 3. reviewer.run(ctx)
        // 4. glossary_curator.run(ctx)
        // 5. commit_chapter: update chapters.premium_status = 'approved'

        todo!("process_chapter: 单章完整流程")
    }

    async fn load_chapters_in_order(
        &self,
        _novel_id: &str,
    ) -> AppResult<Vec<crate::entities::chapters::Model>> {
        todo!("load_chapters_in_order: 按 idx ASC 加载章节")
    }
}
```

- [ ] **Step 4: 创建 premium/mod.rs**

```rust
pub mod agents;
pub mod context;
pub mod orchestrator;

use sea_orm::DatabaseConnection;
use crate::error::AppResult;

/// 精翻 pipeline 入口
pub struct PremiumPipeline {
    db: DatabaseConnection,
}

impl PremiumPipeline {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// 启动精翻流程
    pub async fn run(&self, novel_id: &str) -> AppResult<()> {
        self.bootstrap(novel_id).await?;
        let orchestrator = orchestrator::Orchestrator::new(self.db.clone());
        orchestrator.run_chapter_loop(novel_id).await?;
        Ok(())
    }

    /// 全书 bootstrap：一次性分析，产出 character_bible / style_guide / summaries
    async fn bootstrap(&self, novel_id: &str) -> AppResult<()> {
        let _agent = agents::BootstrapAgent;
        // agent.run(...).await?;
        // 写入 novels.bootstrap_data_json
        // 写入 chapters.summary for each chapter
        // 写入 glossary_entries (origin='bootstrap_agent', status='pending')
        todo!("bootstrap: 全书分析")
    }
}
```

- [ ] **Step 5: 注册 premium 模块**

修改 `server/src/modules/translation/mod.rs`，添加一行：

```rust
pub mod premium;
pub mod translate_impl;
pub mod cache;
pub mod events;
pub mod handlers;
pub mod jobs;
pub mod models;
pub mod providers;
pub mod rate_limiter;
pub mod routes;
pub mod service;
pub mod splitter;
```

- [ ] **Step 6: 编译确认**

Run: `cd server && cargo build 2>&1 | head -10`

Expected: 编译成功（todo!() 宏编译通过，运行时 panic）

---

### Task 7: 编译修复 + 全量测试

**Files:** 可能需要微调的位置

- [ ] **Step 1: 编译并修复所有错误**

Run: `cd server && cargo build 2>&1`

逐一修复所有编译错误。重点关注：
- `novel/handlers.rs` 中 `translation_jobs::ActiveModel` 缺少 `mode` 字段
- `jobs.rs` 中 `translation_jobs::ActiveModel` 如果有构造的地方也需要加 `mode`
- 任何遗漏的 `translation_glossary` 引用

- [ ] **Step 2: 运行全量测试**

Run: `cd server && cargo test`

Expected: 所有现有测试通过。新增的 premium 模块都是 `todo!()` 不会在测试中调用。

- [ ] **Step 3: 验证现有 API 不受影响**

确认以下路由仍正常工作（通过测试或手动验证）：
- `GET/POST/PUT/DELETE /translation/glossary` — 现在操作 `glossary_entries` 表
- `POST /translation/prefetch` — job 的 mode 默认为 'fast'
- `POST /translation/retranslate` — 同上
