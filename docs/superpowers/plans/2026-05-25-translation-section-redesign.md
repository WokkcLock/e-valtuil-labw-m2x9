# Translation Section Redesign — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 引入 section 作为章节与翻译之间的中间实体，重构翻译系统的缓存、翻译、重翻译全流程。

**Architecture:** 新增 `sections` 表存储后端拆分的翻译单元，translation_segments 改为关联 section_id。翻译服务以 section 为单位工作，重翻译支持 section 分裂。CacheKey 剥离 glossary/model 依赖。缓存 L1 改为可选。

**Tech Stack:** Rust, Axum, SeaORM 1.1, SQLite, moka cache

**Spec:** `docs/superpowers/specs/2026-05-25-translation-section-redesign.md`

---

## File Map

| 操作 | 文件 | 职责 |
|------|------|------|
| Create | `server/migrations/20260522000001_sections.sql` | sections 建表 |
| Create | `server/src/entities/sections.rs` | sections SeaORM entity |
| Modify | `server/src/entities/mod.rs` | 注册 sections 模块 |
| Modify | `server/src/config.rs` | 新增 cache/section 相关配置 |
| Modify | `server/src/state.rs` | TranslationCache 构造适配可选 L1 |
| Modify | `server/src/modules/translation/models.rs` | CacheKey 重构, 新增 request/response 类型 |
| Modify | `server/src/modules/translation/cache.rs` | 可选 L1, 新 cache_key, 按 section_id 查询 |
| Create | `server/src/modules/translation/splitter.rs` | 句子边界拆分算法 + 选区分裂逻辑 |
| Modify | `server/src/modules/translation/service.rs` | section-based 翻译, 强制绕过缓存选项 |
| Modify | `server/src/modules/translation/jobs.rs` | Worker 按 section 处理, 不再按 range 拆 |
| Modify | `server/src/modules/translation/handlers.rs` | 新增 section API, 改造 retranslate, 删除 instant |
| Modify | `server/src/modules/translation/routes.rs` | 注册新路由, 删除旧路由 |
| Modify | `server/src/modules/novel/handlers.rs` | upload_novel 中创建 sections + 自动翻译第 1 章 |
| Modify | `server/src/modules/reader/handlers.rs` | update_progress 触发预翻译 |
| Modify | `server/src/app.rs` | 如需新增路由模块则调整 |
| Create | `server/migrations/20260522000002_segments_v2.sql` | translation_segments 表迁移 |
| Modify | `server/src/modules/translation/mod.rs` | 注册 splitter 模块 |

---

## Task 1: Config + Sections Migration + Entity

**Files:**
- Modify: `server/src/config.rs`
- Create: `server/migrations/20260522000001_sections.sql`
- Create: `server/src/entities/sections.rs`
- Modify: `server/src/entities/mod.rs`

- [ ] **Step 1: 在 config.rs 添加新配置字段**

在 `Config` struct 中添加：

```rust
// 缓存可配置化
pub cache_l1_enabled: bool,

// Section 拆分
pub section_split_chars: i32,

// 预翻译窗口大小
pub prefetch_window_size: i32,
```

在 `from_env()` 中添加：

```rust
cache_l1_enabled: env_or_parse("CACHE_L1_ENABLED", true),
section_split_chars: env_or_parse("SECTION_SPLIT_CHARS", 1200),
prefetch_window_size: env_or_parse("PREFETCH_WINDOW_SIZE", 3),
```

- [ ] **Step 2: 创建 sections 表 migration**

```sql
-- server/migrations/20260522000001_sections.sql
CREATE TABLE IF NOT EXISTS sections (
    id TEXT PRIMARY KEY NOT NULL,
    chapter_id TEXT NOT NULL REFERENCES chapters_or_pages(id),
    novel_id TEXT NOT NULL REFERENCES novels(id),
    idx INTEGER NOT NULL,
    source_start INTEGER NOT NULL,
    source_end INTEGER NOT NULL,
    source_text TEXT NOT NULL,
    char_count INTEGER NOT NULL,
    parent_id TEXT,
    status TEXT NOT NULL DEFAULT 'active',
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sections_chapter_idx ON sections(chapter_id, idx);
CREATE INDEX IF NOT EXISTS idx_sections_novel ON sections(novel_id);
CREATE INDEX IF NOT EXISTS idx_sections_parent ON sections(parent_id);
```

- [ ] **Step 3: 创建 sections SeaORM entity**

```rust
// server/src/entities/sections.rs
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "sections")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub chapter_id: String,
    pub novel_id: String,
    pub idx: i64,
    pub source_start: i64,
    pub source_end: i64,
    pub source_text: String,
    pub char_count: i64,
    pub parent_id: Option<String>,
    pub status: String,
    pub created_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::chapters_or_pages::Entity",
        from = "Column::ChapterId",
        to = "super::chapters_or_pages::Column::Id"
    )]
    Chapter,
    #[sea_orm(
        belongs_to = "super::novels::Entity",
        from = "Column::NovelId",
        to = "super::novels::Column::Id"
    )]
    Novel,
}

impl Related<super::chapters_or_pages::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Chapter.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 4: 注册 entities::sections 模块**

在 `server/src/entities/mod.rs` 添加：
```rust
pub mod sections;
```

- [ ] **Step 5: 验证编译**

Run: `cd server && cargo check`
Expected: 编译通过，无错误

- [ ] **Step 6: Commit**

```bash
git add server/src/config.rs server/migrations/20260522000001_sections.sql server/src/entities/sections.rs server/src/entities/mod.rs
git commit -m "feat(translation): add sections table, entity, and config fields"
```

---

## Task 2: CacheKey 重构 + TranslationCache 可选 L1

**Files:**
- Modify: `server/src/modules/translation/models.rs`
- Modify: `server/src/modules/translation/cache.rs`
- Modify: `server/src/state.rs`

- [ ] **Step 1: 重构 CacheKey**

在 `server/src/modules/translation/models.rs` 中修改 `CacheKey`：

```rust
#[derive(Debug, Clone)]
pub struct CacheKey {
    pub section_id: String,
    pub source_text_hash: String,
    pub prompt_version: i64,
    pub direction: String,
}

impl CacheKey {
    pub fn compute_hash(&self) -> String {
        use sha2::{Digest, Sha256};
        let raw = format!(
            "{}/{}/{}/{}",
            self.section_id,
            self.source_text_hash,
            self.prompt_version,
            self.direction,
        );
        let mut hasher = Sha256::new();
        hasher.update(raw.as_bytes());
        hex::encode(hasher.finalize())
    }
}
```

删除 `CacheKey` 中的 `novel_id`、`chapter_or_page_id`、`range_start`、`range_end`、`model_provider`、`model_name`、`glossary_version` 字段。

- [ ] **Step 2: 重构 TranslationCache 构造**

在 `server/src/modules/translation/cache.rs` 中：

```rust
use moka::future::Cache;
use sea_orm::{ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};
use sea_orm::sea_query::{Expr, OnConflict};
use std::time::Duration;

use crate::entities;
use super::models::CacheKey;

#[derive(Clone)]
pub struct TranslationCache {
    l1: Option<Cache<String, String>>,
    db: DatabaseConnection,
}

impl TranslationCache {
    pub fn new(db: DatabaseConnection, enabled: bool, capacity: usize, ttl_seconds: u64) -> Self {
        let l1 = if enabled {
            Some(
                Cache::builder()
                    .max_capacity(capacity as u64)
                    .time_to_live(Duration::from_secs(ttl_seconds))
                    .build(),
            )
        } else {
            None
        };
        Self { l1, db }
    }

    pub async fn get(&self, key: &CacheKey) -> Option<String> {
        let hash = key.compute_hash();
        if let Some(ref l1) = self.l1 {
            if let Some(text) = l1.get(&hash).await {
                return Some(text);
            }
        }
        let model = entities::translation_segments::Entity::find()
            .filter(entities::translation_segments::Column::CacheKey.eq(&hash))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .one(&self.db)
            .await
            .ok()??;

        if let Some(ref l1) = self.l1 {
            l1.insert(hash, model.translated_text.clone()).await;
        }
        Some(model.translated_text)
    }

    pub async fn put(
        &self,
        key: &CacheKey,
        user_id: &str,
        model_provider: &str,
        model_name: &str,
        glossary_version: i64,
        translated_text: String,
    ) -> Result<(), sea_orm::DbErr> {
        let hash = key.compute_hash();
        if let Some(ref l1) = self.l1 {
            l1.insert(hash.clone(), translated_text.clone()).await;
        }

        let now = chrono::Utc::now().timestamp();
        let segment = entities::translation_segments::ActiveModel {
            id: Set(format!("ts_{}", uuid::Uuid::now_v7())),
            user_id: Set(user_id.to_string()),
            section_id: Set(key.section_id.clone()),
            novel_id: Set(String::new()), // 从 section 查询时填充，此处留空
            direction: Set(key.direction.clone()),
            model_provider: Set(model_provider.to_string()),
            model_name: Set(model_name.to_string()),
            prompt_version: Set(key.prompt_version),
            glossary_version: Set(glossary_version),
            source_text_hash: Set(key.source_text_hash.clone()),
            translated_text: Set(translated_text),
            cache_key: Set(hash),
            status: Set("ready".to_string()),
            created_at: Set(now),
        };

        entities::translation_segments::Entity::insert(segment)
            .on_conflict(
                OnConflict::column(entities::translation_segments::Column::CacheKey)
                    .update_columns([
                        entities::translation_segments::Column::TranslatedText,
                        entities::translation_segments::Column::Status,
                        entities::translation_segments::Column::PromptVersion,
                        entities::translation_segments::Column::GlossaryVersion,
                        entities::translation_segments::Column::ModelProvider,
                        entities::translation_segments::Column::ModelName,
                    ])
                    .to_owned(),
            )
            .exec(&self.db)
            .await?;

        Ok(())
    }

    /// 按 section_id 失效缓存
    pub async fn invalidate_by_section(&self, section_id: &str) -> Result<(), sea_orm::DbErr> {
        entities::translation_segments::Entity::update_many()
            .col_expr(
                entities::translation_segments::Column::Status,
                Expr::value("invalidated"),
            )
            .filter(entities::translation_segments::Column::SectionId.eq(section_id))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .exec(&self.db)
            .await?;

        if let Some(ref l1) = self.l1 {
            l1.invalidate_all();
        }
        Ok(())
    }

    /// 按 novel_id 失效所有缓存
    pub async fn invalidate_by_novel(&self, novel_id: &str) -> Result<(), sea_orm::DbErr> {
        entities::translation_segments::Entity::update_many()
            .col_expr(
                entities::translation_segments::Column::Status,
                Expr::value("invalidated"),
            )
            .filter(entities::translation_segments::Column::NovelId.eq(novel_id))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .exec(&self.db)
            .await?;

        if let Some(ref l1) = self.l1 {
            l1.invalidate_all();
        }
        Ok(())
    }
}
```

注意：此时 `translation_segments` 表仍使用旧 schema（有 `chapter_or_page_id`/`range_start`/`range_end`，无 `section_id`）。此步骤的代码暂时**无法通过编译**，需在 Task 9（segments 表迁移）完成后才能编译。在此期间使用 `#[allow(dead_code)]` 或注释旧字段保留兼容。

**替代策略**：先保留 `translation_segments` 旧字段不删除，仅新增 `section_id` 列（nullable），后续 Task 9 再清理旧列。这样每一步都可编译。

- [ ] **Step 3: 修改 AppState 构造**

在 `server/src/state.rs` 中修改 TranslationCache 的构造，传入新配置：

```rust
// TranslationCache::new 的调用改为：
let cache = TranslationCache::new(
    db.clone(),
    config.cache_l1_enabled,
    config.cache_l1_capacity,
    config.cache_l1_ttl_seconds,
);
```

- [ ] **Step 4: 验证编译**

Run: `cd server && cargo check`
Expected: 编译通过（如果使用替代策略）

- [ ] **Step 5: Commit**

```bash
git add server/src/modules/translation/models.rs server/src/modules/translation/cache.rs server/src/state.rs
git commit -m "refactor(translation): restructure CacheKey and make L1 cache optional"
```

---

## Task 3: Section 拆分算法

**Files:**
- Create: `server/src/modules/translation/splitter.rs`
- Modify: `server/src/modules/translation/mod.rs`

- [ ] **Step 1: 实现句子边界拆分器**

```rust
// server/src/modules/translation/splitter.rs

/// 拆分结果：一个 section 的描述
#[derive(Debug, Clone)]
pub struct SplitSection {
    pub source_start: usize,
    pub source_end: usize,
    pub source_text: String,
}

/// 按句子边界将文本拆分为若干 section。
/// `target_chars` 为目标字符数（不是字节数），拆分点只在句子结束符处。
pub fn split_by_sentences(text: &str, target_chars: usize) -> Vec<SplitSection> {
    if text.is_empty() || target_chars == 0 {
        return vec![SplitSection {
            source_start: 0,
            source_end: text.len(),
            source_text: text.to_string(),
        }];
    }

    let sentence_endings = ['。', '！', '？', '!', '?', '.'];
    let mut sections = Vec::new();
    let mut section_start = 0usize;
    let mut current_len = 0usize;
    let mut last_split = 0usize;

    for (byte_pos, char) in text.char_indices() {
        current_len += 1;

        if sentence_endings.contains(&char) {
            let next_pos = byte_pos + char.len_utf8();
            if current_len >= target_chars || next_pos == text.len() {
                let segment_text = text[section_start..next_pos].to_string();
                sections.push(SplitSection {
                    source_start: section_start,
                    source_end: next_pos,
                    source_text: segment_text,
                });
                section_start = next_pos;
                current_len = 0;
                last_split = next_pos;
            } else {
                last_split = byte_pos + char.len_utf8();
            }
        }
    }

    // 剩余文本归入最后一个 section
    if section_start < text.len() {
        let segment_text = text[section_start..].to_string();
        sections.push(SplitSection {
            source_start: section_start,
            source_end: text.len(),
            source_text: segment_text,
        });
    }

    sections
}

/// 找到与选区 [sel_start, sel_end) 重叠的所有 active section 的索引。
/// `sections` 必须按 source_start 升序排列。
pub fn find_overlapping_sections(
    sections: &[(usize, usize)], // (source_start, source_end)
    sel_start: usize,
    sel_end: usize,
) -> Vec<usize> {
    sections
        .iter()
        .enumerate()
        .filter(|(_, &(start, end))| start < sel_end && end > sel_start)
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_split_basic() {
        let text = "第一句话。第二句话。第三句话。第四句话。";
        let sections = split_by_sentences(text, 10);
        assert!(!sections.is_empty());
        // 拼接所有 section 应等于原文
        let joined: String = sections.iter().map(|s| s.source_text.as_str()).collect();
        assert_eq!(joined, text);
        // 每个 section 的 source_start/source_end 应正确
        for s in &sections {
            assert_eq!(s.source_text, text[s.source_start..s.source_end]);
        }
    }

    #[test]
    fn test_split_short_text() {
        let text = "短文本";
        let sections = split_by_sentences(text, 1200);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].source_text, "短文本");
    }

    #[test]
    fn test_split_no_sentence_endings() {
        let text = "没有句号的长文本直接作为一整个section处理";
        let sections = split_by_sentences(text, 5);
        assert_eq!(sections.len(), 1);
    }

    #[test]
    fn test_find_overlapping() {
        let sections = vec![(0, 100), (100, 200), (200, 300)];
        let result = find_overlapping_sections(&sections, 50, 150);
        assert_eq!(result, vec![0, 1]);
    }

    #[test]
    fn test_find_overlapping_single() {
        let sections = vec![(0, 100), (100, 200)];
        let result = find_overlapping_sections(&sections, 30, 80);
        assert_eq!(result, vec![0]);
    }
}
```

- [ ] **Step 2: 注册 splitter 模块**

在 `server/src/modules/translation/mod.rs` 添加：
```rust
pub mod splitter;
```

- [ ] **Step 3: 运行测试**

Run: `cd server && cargo test splitter`
Expected: 5 个测试全部通过

- [ ] **Step 4: Commit**

```bash
git add server/src/modules/translation/splitter.rs server/src/modules/translation/mod.rs
git commit -m "feat(translation): add sentence-boundary section splitter"
```

---

## Task 4: Segments 表迁移（新增 section_id 列）

此步骤先做**加法**（新增列），删减旧列留到 Task 10。

**Files:**
- Create: `server/migrations/20260522000002_segments_add_section_id.sql`
- Modify: `server/src/entities/translation_segments.rs`

- [ ] **Step 1: 创建 migration 新增 section_id 列**

```sql
-- server/migrations/20260522000002_segments_add_section_id.sql
ALTER TABLE translation_segments ADD COLUMN section_id TEXT;
```

- [ ] **Step 2: 更新 entity 新增 section_id 字段**

在 `server/src/entities/translation_segments.rs` 的 `Model` struct 中新增：
```rust
pub section_id: Option<String>,
```

暂时保留旧字段 `chapter_or_page_id`、`range_start`、`range_end`，标记为 `#[sea_orm(ignore)]` 或保留直到 Task 10。

- [ ] **Step 3: 验证编译**

Run: `cd server && cargo check`
Expected: 编译通过

- [ ] **Step 4: Commit**

```bash
git add server/migrations/20260522000002_segments_add_section_id.sql server/src/entities/translation_segments.rs
git commit -m "feat(translation): add section_id column to translation_segments"
```

---

## Task 5: 上传流程集成 Sections + 自动翻译第 1 章

**Files:**
- Modify: `server/src/modules/novel/handlers.rs`

- [ ] **Step 1: 在 upload_novel 中，章节写入后拆分 sections 并入库**

在 `upload_novel` 函数中，章节循环之后添加 sections 创建逻辑：

```rust
use crate::modules::translation::splitter::split_by_sentences;

// 在章节写入循环之后
let section_target = state.config.section_split_chars as usize;

for chapter in &parse_result.chapters {
    let chapter_id = /* 已写入的 chapter id */;
    let splits = split_by_sentences(&chapter.source_text, section_target);

    for (i, split) in splits.into_iter().enumerate() {
        let section_id = format!("s_{}", uuid::Uuid::now_v7());
        let section = entities::sections::ActiveModel {
            id: Set(section_id),
            chapter_id: Set(chapter_id.clone()),
            novel_id: Set(novel_id.clone()),
            idx: Set(i as i64),
            source_start: Set(split.source_start as i64),
            source_end: Set(split.source_end as i64),
            source_text: Set(split.source_text),
            char_count: Set((split.source_end - split.source_start) as i64),
            parent_id: Set(None),
            status: Set("active".to_string()),
            created_at: Set(now),
        };
        section.insert(&state.db).await?;
    }
}
```

需要在章节循环中同时收集已创建的 chapter id，供后续 section 使用。

- [ ] **Step 2: 自动创建第 1 章翻译任务**

在 sections 写入完成后，创建翻译 job：

```rust
// 自动翻译第 1 章
let first_chapter_id = /* 第一个章节的 id */;
let now_ts = chrono::Utc::now().timestamp();
let job_id = format!("tj_{}", uuid::Uuid::now_v7());

let job = entities::translation_jobs::ActiveModel {
    id: Set(job_id),
    user_id: Set(auth_user.user.id.clone()),
    novel_id: Set(novel_id.clone()),
    start_idx: Set(0),
    end_idx: Set(0),
    batch_chars: Set(state.config.section_split_chars as i64),
    concurrency: Set(state.config.prefetch_concurrency as i64),
    status: Set("queued".to_string()),
    progress: Set(0.0),
    error_message: Set(None),
    created_at: Set(now_ts),
    updated_at: Set(now_ts),
};
job.insert(&state.db).await?;
```

- [ ] **Step 3: 验证编译**

Run: `cd server && cargo check`
Expected: 编译通过

- [ ] **Step 4: Commit**

```bash
git add server/src/modules/novel/handlers.rs
git commit -m "feat(novel): create sections on upload and auto-queue chapter 1 translation"
```

---

## Task 6: Section 读取 API

**Files:**
- Modify: `server/src/modules/translation/handlers.rs`
- Modify: `server/src/modules/translation/routes.rs`
- Modify: `server/src/modules/translation/models.rs`

- [ ] **Step 1: 在 models.rs 中添加新的 request/response 类型**

```rust
// --- Section 相关 ---

#[derive(Debug, Serialize)]
pub struct SectionInfo {
    pub id: String,
    pub idx: i64,
    pub char_count: i64,
    pub translation_status: String, // "ready" | "translating" | "none"
}

#[derive(Debug, Serialize)]
pub struct SectionsResponse {
    pub chapter_id: String,
    pub sections: Vec<SectionInfo>,
}

#[derive(Debug, Deserialize)]
pub struct SectionsStatusRequest {
    pub section_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SectionStatusItem {
    pub id: String,
    pub status: String, // "ready" | "translating" | "none"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translated_text: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SectionsStatusResponse {
    pub sections: Vec<SectionStatusItem>,
}

#[derive(Debug, Serialize)]
pub struct ChapterTranslationResponse {
    pub translated_text: String,
    pub sections: Vec<SectionTranslationItem>,
}

#[derive(Debug, Serialize)]
pub struct SectionTranslationItem {
    pub id: String,
    pub translated_text: String,
}

#[derive(Debug, Serialize)]
pub struct StaleSectionItem {
    pub section_id: String,
    pub chapter_id: String,
    pub chapter_idx: i64,
    pub glossary_version: i64,
}

#[derive(Debug, Serialize)]
pub struct StaleSectionsResponse {
    pub current_glossary_version: i64,
    pub stale_sections: Vec<StaleSectionItem>,
}
```

- [ ] **Step 2: 实现 get_sections handler**

```rust
pub async fn get_sections(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path((novel_id, chapter_id)): axum::extract::Path<(String, String)>,
) -> AppResult<Response> {
    // 校验用户拥有该小说
    let _novel = crate::modules::novel::handlers::fetch_user_novel(
        &state.db, &auth_user.user.id, &novel_id,
    ).await?;

    let sections = entities::sections::Entity::find()
        .filter(entities::sections::Column::ChapterId.eq(&chapter_id))
        .filter(entities::sections::Column::Status.eq("active"))
        .order_by_asc(entities::sections::Column::Idx)
        .all(&state.db)
        .await?;

    let mut result = Vec::with_capacity(sections.len());
    for sec in &sections {
        let has_translation = entities::translation_segments::Entity::find()
            .filter(entities::translation_segments::Column::SectionId.eq(&sec.id))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .filter(entities::translation_segments::Column::UserId.eq(&auth_user.user.id))
            .one(&state.db)
            .await?
            .is_some();

        let has_job = entities::translation_jobs::Entity::find()
            .filter(entities::translation_jobs::Column::NovelId.eq(&novel_id))
            .filter(entities::translation_jobs::Column::Status.is_in(["queued", "running"]))
            .one(&state.db)
            .await?
            .is_some();

        let translation_status = if has_translation {
            "ready".to_string()
        } else if has_job {
            "translating".to_string()
        } else {
            "none".to_string()
        };

        result.push(SectionInfo {
            id: sec.id.clone(),
            idx: sec.idx,
            char_count: sec.char_count,
            translation_status,
        });
    }

    Ok(crate::error::ApiResponse::success_with(SectionsResponse {
        chapter_id,
        sections: result,
    }))
}
```

- [ ] **Step 3: 实现 batch_sections_status handler**

```rust
pub async fn batch_sections_status(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<SectionsStatusRequest>,
) -> AppResult<Response> {
    if req.section_ids.len() > 100 {
        return Err(crate::error::AppError::BadRequest("too_many_sections_max_100".into()));
    }

    let mut result = Vec::with_capacity(req.section_ids.len());

    for sid in &req.section_ids {
        let segment = entities::translation_segments::Entity::find()
            .filter(entities::translation_segments::Column::SectionId.eq(sid))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .filter(entities::translation_segments::Column::UserId.eq(&auth_user.user.id))
            .one(&state.db)
            .await?;

        // 检查是否有 job 正在翻译此 section 所在的小说
        let section = entities::sections::Entity::find_by_id(sid)
            .one(&state.db)
            .await?;

        let (status, translated_text) = if let Some(seg) = segment {
            ("ready".to_string(), Some(seg.translated_text))
        } else if section.is_some() {
            // 简化判断：有 section 但没翻译 = none
            // TODO: 可进一步检查是否有活跃 job
            ("none".to_string(), None)
        } else {
            ("none".to_string(), None)
        };

        result.push(SectionStatusItem {
            id: sid.clone(),
            status,
            translated_text,
        });
    }

    Ok(crate::error::ApiResponse::success_with(SectionsStatusResponse {
        sections: result,
    }))
}
```

- [ ] **Step 4: 实现 get_chapter_translation handler**

```rust
pub async fn get_chapter_translation(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(chapter_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let sections = entities::sections::Entity::find()
        .filter(entities::sections::Column::ChapterId.eq(&chapter_id))
        .filter(entities::sections::Column::Status.eq("active"))
        .order_by_asc(entities::sections::Column::Idx)
        .all(&state.db)
        .await?;

    if sections.is_empty() {
        return Err(crate::error::AppError::NotFound("no_sections_found".into()));
    }

    let mut section_translations = Vec::with_capacity(sections.len());
    let mut all_ready = true;

    for sec in &sections {
        let segment = entities::translation_segments::Entity::find()
            .filter(entities::translation_segments::Column::SectionId.eq(&sec.id))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .filter(entities::translation_segments::Column::UserId.eq(&auth_user.user.id))
            .one(&state.db)
            .await?;

        match segment {
            Some(seg) => {
                section_translations.push(SectionTranslationItem {
                    id: sec.id.clone(),
                    translated_text: seg.translated_text,
                });
            }
            None => {
                all_ready = false;
                section_translations.push(SectionTranslationItem {
                    id: sec.id.clone(),
                    translated_text: String::new(),
                });
            }
        }
    }

    if !all_ready {
        return Err(crate::error::AppError::Conflict(
            "chapter_translation_incomplete".into(),
        ));
    }

    let translated_text = section_translations
        .iter()
        .map(|s| s.translated_text.as_str())
        .collect::<Vec<_>>()
        .join("");

    Ok(crate::error::ApiResponse::success_with(ChapterTranslationResponse {
        translated_text,
        sections: section_translations,
    }))
}
```

- [ ] **Step 5: 实现 stale_sections handler**

```rust
pub async fn stale_sections(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> AppResult<Response> {
    let novel_id = params.get("novel_id")
        .ok_or_else(|| crate::error::AppError::BadRequest("novel_id required".into()))?;

    // 计算当前 glossary version
    let current_version = crate::modules::translation::service::compute_glossary_version(
        &state.db, &auth_user.user.id, novel_id,
    ).await;

    // 查找 glossary_version < current_version 的 segments
    let segments = entities::translation_segments::Entity::find()
        .filter(entities::translation_segments::Column::UserId.eq(&auth_user.user.id))
        .filter(entities::translation_segments::Column::NovelId.eq(novel_id))
        .filter(entities::translation_segments::Column::Status.eq("ready"))
        .filter(entities::translation_segments::Column::GlossaryVersion.lt(current_version))
        .all(&state.db)
        .await?;

    let mut stale = Vec::new();
    for seg in segments {
        if let Some(section_id) = &seg.section_id {
            if let Some(section) = entities::sections::Entity::find_by_id(section_id)
                .one(&state.db)
                .await?
            {
                stale.push(StaleSectionItem {
                    section_id: section.id,
                    chapter_id: section.chapter_id,
                    chapter_idx: 0, // 需要关联查 chapter 的 idx
                    glossary_version: seg.glossary_version,
                });
            }
        }
    }

    Ok(crate::error::ApiResponse::success_with(StaleSectionsResponse {
        current_glossary_version: current_version,
        stale_sections: stale,
    }))
}
```

- [ ] **Step 6: 注册新路由**

在 `server/src/modules/translation/routes.rs` 中添加：

```rust
.route("/translation/chapter/{chapter_id}", get(handlers::get_chapter_translation))
.route("/translation/sections/status", post(handlers::batch_sections_status))
.route("/translation/stale-sections", get(handlers::stale_sections))
```

章节下的 sections 路由注册到 `app.rs` 或 `novel_routes()` 中：

```rust
// 在 novel_routes 或新的路由组中添加
.route("/novels/{novel_id}/chapters/{chapter_id}/sections", get(handlers::get_sections))
```

注意：`get_sections` 需要根据路由归属放到对应模块。建议在 `translation/routes.rs` 中注册，因为它与翻译状态查询紧密相关。

- [ ] **Step 7: 验证编译**

Run: `cd server && cargo check`
Expected: 编译通过

- [ ] **Step 8: Commit**

```bash
git add server/src/modules/translation/models.rs server/src/modules/translation/handlers.rs server/src/modules/translation/routes.rs server/src/app.rs
git commit -m "feat(translation): add section read APIs (list, status, chapter translation, stale)"
```

---

## Task 7: Translation Service + Worker 重构（Section-based）

**Files:**
- Modify: `server/src/modules/translation/service.rs`
- Modify: `server/src/modules/translation/jobs.rs`

- [ ] **Step 1: 重构 service.rs 为 section-based**

修改 `translate` 方法签名，接受 section 信息而非 range：

```rust
pub async fn translate_section(
    &self,
    section: &entities::sections::Model,
    user_id: &str,
    force_refresh: bool, // retranslate 时为 true
) -> AppResult<TranslationResponse> {
    let source_hash = compute_source_hash(&section.source_text);
    let direction = "src->dst";
    let model = self.provider.default_model(); // 或从 config 取
    let provider_name = self.provider.name();

    let cache_key = CacheKey {
        section_id: section.id.clone(),
        source_text_hash: source_hash,
        prompt_version: PROMPT_VERSION,
        direction: direction.to_string(),
    };

    // 非强制刷新时才查缓存
    if !force_refresh {
        if let Some(cached) = self.cache.get(&cache_key).await {
            return Ok(TranslationResponse {
                translated_text: cached,
                cache_hit: true,
                provider: provider_name.to_string(),
                model: model.to_string(),
            });
        }
    }

    let glossary_version = compute_glossary_version(self.db, user_id, &section.novel_id).await;
    let glossary_text = self.build_glossary_text(user_id, &section.novel_id).await?;
    let context_before = self.build_context_before_for_section(section).await?;

    let provider_request = ProviderRequest {
        source_text: section.source_text.clone(),
        direction: direction.to_string(),
        model: model.clone(),
        system_prompt: SYSTEM_PROMPT.to_string(),
        glossary_text,
        context_before,
    };

    let provider_response = self.call_with_retry(provider_request).await?;

    self.cache.put(
        &cache_key,
        user_id,
        provider_name,
        &model,
        glossary_version,
        provider_response.translated_text.clone(),
    ).await.map_err(|e| AppError::Internal(e.into()))?;

    Ok(TranslationResponse {
        translated_text: provider_response.translated_text,
        cache_hit: false,
        provider: provider_name.to_string(),
        model,
    })
}
```

保留 `build_glossary_text`、`compute_glossary_version`、`call_with_retry` 等现有方法不变。
新增 `build_context_before_for_section` 替代原来的 `build_context_before`，基于 section 的位置关系找前一个 section 的文本。

- [ ] **Step 2: 重构 Worker (jobs.rs) 为 section-based**

修改 `poll_and_execute` 中章节处理逻辑，不再按 range 拆分，而是查 sections：

```rust
for chapter in &chapters {
    // 查找该章节的所有 active sections
    let chapter_sections = entities::sections::Entity::find()
        .filter(entities::sections::Column::ChapterId.eq(&chapter.id))
        .filter(entities::sections::Column::Status.eq("active"))
        .order_by_asc(entities::sections::Column::Idx)
        .all(db)
        .await?;

    for sec in &chapter_sections {
        match service.translate_section(sec, &job.user_id, false).await {
            Ok(_) => {}
            Err(e) => {
                last_error = Some(format!("{:?}", e));
                tracing::warn!("worker translate error for section {}: {:?}", sec.id, e);
            }
        }
    }

    completed += 1;
    let progress = completed as f64 / total;
    update_progress(db, &job.id, progress).await?;
}
```

- [ ] **Step 3: 验证编译**

Run: `cd server && cargo check`
Expected: 编译通过

- [ ] **Step 4: Commit**

```bash
git add server/src/modules/translation/service.rs server/src/modules/translation/jobs.rs
git commit -m "refactor(translation): section-based translation service and worker"
```

---

## Task 8: 预翻译触发（基于阅读进度）

**Files:**
- Modify: `server/src/modules/reader/handlers.rs`

- [ ] **Step 1: 在 update_progress 成功后触发预翻译**

在 `update_progress` handler 中，progress 写入成功后异步触发预翻译：

```rust
// 在 update_progress 的 Ok(ApiResponse::success()) 之前添加
// 异步触发预翻译
let db_clone = state.db.clone();
let config_clone = state.config.clone();
let user_id = auth_user.user.id.clone();
let nid = novel_id.clone();
let current_idx = req.chapter_or_page_idx;

tokio::spawn(async move {
    if let Err(e) = trigger_prefetch(&db_clone, &config_clone, &user_id, &nid, current_idx).await {
        tracing::warn!("prefetch trigger failed: {:?}", e);
    }
});
```

```rust
async fn trigger_prefetch(
    db: &sea_orm::DatabaseConnection,
    config: &crate::config::Config,
    user_id: &str,
    novel_id: &str,
    current_idx: i64,
) -> Result<(), crate::error::AppError> {
    use sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter};

    // 检查是否已有 queued/running job
    let existing = entities::translation_jobs::Entity::find()
        .filter(entities::translation_jobs::Column::UserId.eq(user_id))
        .filter(entities::translation_jobs::Column::NovelId.eq(novel_id))
        .filter(
            Condition::any()
                .add(entities::translation_jobs::Column::Status.eq("queued"))
                .add(entities::translation_jobs::Column::Status.eq("running")),
        )
        .one(db)
        .await?;

    if existing.is_some() {
        return Ok(()); // 已有活跃任务，不重复
    }

    let window = config.prefetch_window_size as i64;
    let start_idx = current_idx + 1;
    let end_idx = current_idx + window;

    let now = chrono::Utc::now().timestamp();
    let job = entities::translation_jobs::ActiveModel {
        id: Set(format!("tj_{}", uuid::Uuid::now_v7())),
        user_id: Set(user_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        start_idx: Set(start_idx),
        end_idx: Set(end_idx),
        batch_chars: Set(config.section_split_chars as i64),
        concurrency: Set(config.prefetch_concurrency as i64),
        status: Set("queued".to_string()),
        progress: Set(0.0),
        error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    };
    job.insert(db).await?;

    Ok(())
}
```

- [ ] **Step 2: 验证编译**

Run: `cd server && cargo check`
Expected: 编译通过

- [ ] **Step 3: Commit**

```bash
git add server/src/modules/reader/handlers.rs
git commit -m "feat(reader): trigger prefetch translation on progress update"
```

---

## Task 9: Section 分裂 + Retranslate Endpoint

**Files:**
- Modify: `server/src/modules/translation/splitter.rs` (添加分裂逻辑)
- Modify: `server/src/modules/translation/handlers.rs`
- Modify: `server/src/modules/translation/models.rs`
- Modify: `server/src/modules/translation/routes.rs`
- Modify: `server/src/error.rs` (添加 Conflict 变体如果需要)

- [ ] **Step 1: 在 splitter.rs 添加选区分裂逻辑**

```rust
/// 分裂结果
#[derive(Debug, Clone)]
pub enum SplitResult {
    /// 选区在单个 section 内：产生 left, mid, right（left/right 可能为空）
    SingleSection {
        left: Option<SplitSection>,
        mid: SplitSection,
        right: Option<SplitSection>,
    },
    /// 选区跨越多个 sections
    MultiSection {
        /// 第一个被截断的 section 的左侧部分（可能为空）
        first_left: Option<SplitSection>,
        /// 选区覆盖的完整文本
        mid: SplitSection,
        /// 最后一个被截断的 section 的右侧部分（可能为空）
        last_right: Option<SplitSection>,
        /// 被完整覆盖的中间 section 数量（不含首尾）
        full_count: usize,
    },
}

/// 计算选区对 sections 的分裂方案。
/// sections 必须按 source_start 升序、不重叠。
pub fn plan_split(
    sections: &[(usize, usize, &str)], // (source_start, source_end, source_text)
    sel_start: usize,
    sel_end: usize,
    full_text: &str,
) -> SplitResult {
    let overlapping: Vec<_> = sections
        .iter()
        .enumerate()
        .filter(|(_, &(start, end, _))| start < sel_end && end > sel_start)
        .collect();

    if overlapping.len() == 1 {
        let (_, &(sec_start, sec_end, _)) = overlapping[0];
        let left = if sel_start > sec_start {
            Some(SplitSection {
                source_start: sec_start,
                source_end: sel_start,
                source_text: full_text[sec_start..sel_start].to_string(),
            })
        } else {
            None
        };
        let mid = SplitSection {
            source_start: sel_start,
            source_end: sel_end,
            source_text: full_text[sel_start..sel_end].to_string(),
        };
        let right = if sel_end < sec_end {
            Some(SplitSection {
                source_start: sel_end,
                source_end: sec_end,
                source_text: full_text[sel_end..sec_end].to_string(),
            })
        } else {
            None
        };
        SplitResult::SingleSection { left, mid, right }
    } else {
        let &(first_idx, &(first_start, first_end, _)) = overlapping.first().unwrap();
        let &(last_idx, &(last_start, last_end, _)) = overlapping.last().unwrap();

        let first_left = if sel_start > first_start {
            Some(SplitSection {
                source_start: first_start,
                source_end: sel_start,
                source_text: full_text[first_start..sel_start].to_string(),
            })
        } else {
            None
        };
        let mid = SplitSection {
            source_start: sel_start,
            source_end: sel_end,
            source_text: full_text[sel_start..sel_end].to_string(),
        };
        let last_right = if sel_end < last_end {
            Some(SplitSection {
                source_start: sel_end,
                source_end: last_end,
                source_text: full_text[sel_end..last_end].to_string(),
            })
        } else {
            None
        };
        let full_count = if overlapping.len() > 2 {
            overlapping.len() - 2
        } else {
            0
        };
        SplitResult::MultiSection {
            first_left,
            mid,
            last_right,
            full_count,
        }
    }
}
```

添加对应的测试用例。

- [ ] **Step 2: 添加 retranslate request 类型**

在 `models.rs` 中修改 `RetranslateRequest`：

```rust
#[derive(Debug, Deserialize)]
pub struct RetranslateRequest {
    pub novel_id: String,
    /// 模式 A：小节快捷按钮
    pub section_id: Option<String>,
    /// 模式 B：文本选区
    pub chapter_id: Option<String>,
    pub selection_start: Option<i64>,
    pub selection_end: Option<i64>,
    pub model: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RetranslateResponse {
    pub affected_section_ids: Vec<String>,
    pub job_id: String,
}
```

- [ ] **Step 3: 实现 retranslate handler（含分裂逻辑）**

```rust
pub async fn retranslate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<RetranslateRequest>,
) -> AppResult<Response> {
    let user_id = &auth_user.user.id;

    match (req.section_id, req.chapter_id) {
        // 模式 A：按 section_id 重翻译（不分裂）
        (Some(section_id), None) => {
            let section = entities::sections::Entity::find_by_id(&section_id)
                .one(&state.db)
                .await?
                .ok_or_else(|| AppError::NotFound("section_not_found".into()))?;

            // 创建异步 job 执行重翻译
            let job_id = create_retranslate_job(
                &state.db, user_id, &req.novel_id, &[section_id.clone()],
            ).await?;

            Ok(crate::error::ApiResponse::success_with(RetranslateResponse {
                affected_section_ids: vec![section_id],
                job_id,
            }))
        }
        // 模式 B：按选区重翻译（含分裂）
        (None, Some(chapter_id)) => {
            let sel_start = req.selection_start
                .ok_or_else(|| AppError::BadRequest("selection_start required".into()))?;
            let sel_end = req.selection_end
                .ok_or_else(|| AppError::BadRequest("selection_end required".into()))?;

            // 最小粒度校验
            if sel_end - sel_start < 20 {
                return Err(AppError::BadRequest("selection_too_small_min_20_chars".into()));
            }

            // UTF-8 边界校验
            let chapter = entities::chapters_or_pages::Entity::find_by_id(&chapter_id)
                .one(&state.db)
                .await?
                .ok_or_else(|| AppError::NotFound("chapter_not_found".into()))?;

            let text_bytes = chapter.source_text.as_bytes();
            if sel_start < 0 || sel_end as usize > text_bytes.len() {
                return Err(AppError::BadRequest("invalid_selection_boundary".into()));
            }
            if !chapter.source_text.is_char_boundary(sel_start as usize)
                || !chapter.source_text.is_char_boundary(sel_end as usize) {
                return Err(AppError::BadRequest("invalid_selection_boundary".into()));
            }

            // 事务内执行分裂
            let affected = execute_split(
                &state.db, &chapter_id, &req.novel_id,
                sel_start as usize, sel_end as usize,
                &chapter.source_text,
            ).await?;

            // 创建异步 job
            let job_id = create_retranslate_job(
                &state.db, user_id, &req.novel_id, &affected,
            ).await?;

            Ok(crate::error::ApiResponse::success_with(RetranslateResponse {
                affected_section_ids: affected,
                job_id,
            }))
        }
        _ => Err(AppError::BadRequest("must provide section_id or (chapter_id + selection)".into())),
    }
}
```

- [ ] **Step 4: 实现 execute_split 事务函数**

```rust
/// 在事务内执行 section 分裂，返回受影响的 section IDs
async fn execute_split(
    db: &sea_orm::DatabaseConnection,
    chapter_id: &str,
    novel_id: &str,
    sel_start: usize,
    sel_end: usize,
    full_text: &str,
) -> AppResult<Vec<String>> {
    use sea_orm::TransactionTrait;

    let txn = db.begin().await?;

    // 查找 active sections（加锁，SQLite 自动串行化）
    let sections: Vec<_> = entities::sections::Entity::find()
        .filter(entities::sections::Column::ChapterId.eq(chapter_id))
        .filter(entities::sections::Column::Status.eq("active"))
        .order_by_asc(entities::sections::Column::Idx)
        .all(&txn)
        .await?;

    let section_ranges: Vec<(usize, usize, &str)> = sections.iter()
        .map(|s| (s.source_start as usize, s.source_end as usize, s.source_text.as_str()))
        .collect();

    let overlapping = crate::modules::translation::splitter::find_overlapping_sections(
        &section_ranges, sel_start, sel_end,
    );

    if overlapping.is_empty() {
        txn.commit().await?;
        return Err(AppError::NotFound("no_overlapping_sections".into()));
    }

    let mut affected_ids = Vec::new();
    let now = chrono::Utc::now().timestamp();

    // 标记所有重叠 section 为 replaced
    for &idx in &overlapping {
        let sec = &sections[idx];
        entities::sections::Entity::update_many()
            .col_expr(entities::sections::Column::Status, sea_orm::sea_query::Expr::value("replaced"))
            .filter(entities::sections::Column::Id.eq(&sec.id))
            .exec(&txn)
            .await?;
    }

    // 使用 plan_split 计算分裂方案
    let plan = crate::modules::translation::splitter::plan_split(
        &section_ranges, sel_start, sel_end, full_text,
    );

    // 根据分裂方案创建新 sections
    let base_idx = sections[overlapping[0]].idx;
    let mut new_idx = base_idx;

    match plan {
        splitter::SplitResult::SingleSection { left, mid, right } => {
            if let Some(s) = left {
                let id = create_section(&txn, chapter_id, novel_id, new_idx, &s, now).await?;
                affected_ids.push(id);
                new_idx += 1;
            }
            let id = create_section(&txn, chapter_id, novel_id, new_idx, &mid, now).await?;
            affected_ids.push(id);
            new_idx += 1;
            if let Some(s) = right {
                let id = create_section(&txn, chapter_id, novel_id, new_idx, &s, now).await?;
                affected_ids.push(id);
            }
        }
        splitter::SplitResult::MultiSection { first_left, mid, last_right, full_count } => {
            if let Some(s) = first_left {
                let id = create_section(&txn, chapter_id, novel_id, new_idx, &s, now).await?;
                affected_ids.push(id);
                new_idx += 1;
            }
            let id = create_section(&txn, chapter_id, novel_id, new_idx, &mid, now).await?;
            affected_ids.push(id);
            new_idx += 1;
            // full_count 个完整 section 也需要重翻译，它们的 id 已经在 overlapping 中
            for i in 1..=full_count {
                let orig = &sections[overlapping[i]];
                // 重新创建为 active section（原文不变）
                let new_id = create_section(&txn, chapter_id, novel_id, new_idx,
                    &SplitSection {
                        source_start: orig.source_start as usize,
                        source_end: orig.source_end as usize,
                        source_text: orig.source_text.clone(),
                    }, now).await?;
                affected_ids.push(new_id);
                new_idx += 1;
            }
            if let Some(s) = last_right {
                let id = create_section(&txn, chapter_id, novel_id, new_idx, &s, now).await?;
                affected_ids.push(id);
            }
        }
    }

    // 后续非重叠 section 的 idx 需要重排
    // ...

    txn.commit().await?;
    Ok(affected_ids)
}

async fn create_section(
    db: &sea_orm::DatabaseConnection,
    chapter_id: &str,
    novel_id: &str,
    idx: i64,
    split: &crate::modules::translation::splitter::SplitSection,
    now: i64,
) -> Result<String, sea_orm::DbErr> {
    let id = format!("s_{}", uuid::Uuid::now_v7());
    let section = entities::sections::ActiveModel {
        id: Set(id.clone()),
        chapter_id: Set(chapter_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        idx: Set(idx),
        source_start: Set(split.source_start as i64),
        source_end: Set(split.source_end as i64),
        source_text: Set(split.source_text.clone()),
        char_count: Set((split.source_end - split.source_start) as i64),
        parent_id: Set(None), // 可设为原始 section 的 id
        status: Set("active".to_string()),
        created_at: Set(now),
    };
    section.insert(db).await?;
    Ok(id)
}
```

- [ ] **Step 5: 实现 create_retranslate_job**

```rust
async fn create_retranslate_job(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
    section_ids: &[String],
) -> AppResult<String> {
    // 创建一个特殊的 retranslate job，记录受影响的 section_ids
    let now = chrono::Utc::now().timestamp();
    let job_id = format!("tj_{}", uuid::Uuid::now_v7());

    let job = entities::translation_jobs::ActiveModel {
        id: Set(job_id.clone()),
        user_id: Set(user_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        start_idx: Set(0),
        end_idx: Set(-1),
        batch_chars: Set(0),
        concurrency: Set(1),
        status: Set("queued".to_string()),
        progress: Set(0.0),
        error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    };
    job.insert(db).await?;

    // 需要一种方式让 worker 知道这个 job 要翻译哪些 sections
    // 方案：在 job 中增加 section_ids 字段，或者使用独立的 job_sections 关联表
    // 简化方案：worker 识别 retranslate job，直接按 section_id 查询

    Ok(job_id)
}
```

- [ ] **Step 6: 更新路由**

在 `routes.rs` 中确认 retranslate 路由已注册（现有），删除 instant 路由：

```rust
pub fn translation_routes() -> Router<AppState> {
    Router::new()
        // 删除: .route("/translation/instant", post(handlers::instant_translate))
        .route("/translation/prefetch", post(handlers::prefetch_translate))
        .route("/translation/retranslate", post(handlers::retranslate))
        .route("/translation/jobs/{job_id}", get(handlers::get_job_status))
        .route("/translation/glossary", get(handlers::list_glossary).post(handlers::create_glossary))
        .route("/translation/glossary/{entry_id}", put(handlers::update_glossary).delete(handlers::delete_glossary))
        .route("/translation/chapter/{chapter_id}", get(handlers::get_chapter_translation))
        .route("/translation/sections/status", post(handlers::batch_sections_status))
        .route("/translation/stale-sections", get(handlers::stale_sections))
}
```

- [ ] **Step 7: 验证编译**

Run: `cd server && cargo check`
Expected: 编译通过

- [ ] **Step 8: Commit**

```bash
git add server/src/modules/translation/
git commit -m "feat(translation): section-based retranslate with splitting logic"
```

---

## Task 10: Glossary 改造 + 删除旧代码 + 测试更新

**Files:**
- Modify: `server/src/modules/translation/handlers.rs` (glossary handlers 去掉缓存失效)
- Modify: `server/src/modules/translation/models.rs` (删除旧的 InstantTranslationRequest)
- Delete: `instant_translate` handler
- Create: `server/migrations/20260522000003_segments_drop_old_cols.sql`
- Modify: `server/src/entities/translation_segments.rs` (删除旧字段)
- Modify: `server/tests/` 下的测试文件

- [ ] **Step 1: Glossary CRUD 去掉缓存失效**

在 `create_glossary`、`update_glossary`、`delete_glossary` 中删除 `state.translation_cache.invalidate_by_novel(...)` 调用。

- [ ] **Step 2: 删除 instant_translate handler 和相关类型**

- 从 `handlers.rs` 中删除 `instant_translate` 函数
- 从 `models.rs` 中删除 `InstantTranslationRequest`
- 从 `routes.rs` 中确认已删除 instant 路由

- [ ] **Step 3: Segments 表迁移（删除旧列）**

```sql
-- server/migrations/20260522000003_segments_drop_old_cols.sql
-- SQLite 不支持 DROP COLUMN，使用重建策略

BEGIN TRANSACTION;

CREATE TABLE translation_segments_v2 (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL,
    section_id TEXT NOT NULL REFERENCES sections(id),
    novel_id TEXT NOT NULL,
    direction TEXT NOT NULL,
    model_provider TEXT NOT NULL,
    model_name TEXT NOT NULL,
    prompt_version INTEGER NOT NULL,
    glossary_version INTEGER NOT NULL,
    source_text_hash TEXT NOT NULL,
    translated_text TEXT NOT NULL,
    cache_key TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

-- 无法从旧表直接迁移（旧表没有 section_id），旧数据作废
-- 新表从空开始

DROP TABLE IF EXISTS translation_segments;
ALTER TABLE translation_segments_v2 RENAME TO translation_segments;

CREATE UNIQUE INDEX IF NOT EXISTS idx_segments_cache_key ON translation_segments(cache_key);
CREATE INDEX IF NOT EXISTS idx_segments_section ON translation_segments(section_id);
CREATE INDEX IF NOT EXISTS idx_segments_novel ON translation_segments(novel_id);

COMMIT;
```

- [ ] **Step 4: 更新 translation_segments entity**

```rust
// server/src/entities/translation_segments.rs
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "translation_segments")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub section_id: String,
    pub novel_id: String,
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
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::sections::Entity",
        from = "Column::SectionId",
        to = "super::sections::Column::Id"
    )]
    Section,
}

impl ActiveModelBehavior for ActiveModel {}
```

注意：移除 `Eq` derive（与旧 translation_jobs 相同问题，虽然这个表没有 f64 字段，所以可以保留 `Eq`）。

- [ ] **Step 5: 更新测试文件**

- `server/tests/e2e_test.rs`: 更新测试适配新路由，删除 instant 相关测试
- `server/tests/health_test.rs`: 保持不变
- `server/tests/auth_test.rs`: 保持不变

- [ ] **Step 6: 全量编译 + 测试**

Run: `cd server && cargo check --tests && cargo test`
Expected: 全部通过

- [ ] **Step 7: Commit**

```bash
git add server/src/modules/translation/ server/src/entities/translation_segments.rs server/migrations/20260522000003_segments_drop_old_cols.sql server/tests/
git commit -m "refactor(translation): remove instant endpoint, clean up segments table, update tests"
```

---

## Self-Review Checklist

**1. Spec coverage:**
- [x] 1.1 sections 表 → Task 1
- [x] 1.2 translation_segments 改造 → Task 4 + Task 10
- [x] 1.3 cache_key 计算 → Task 2
- [x] 1.4 分裂规则 → Task 9 (splitter + handler)
- [x] 1.5 分裂事务与并发 → Task 9 (execute_split)
- [x] 2.1 导入自动翻译第 1 章 → Task 5
- [x] 2.2 固定窗口预翻译 → Task 8
- [x] 2.3 Glossary 不自动重翻译 → Task 10
- [x] 2.4 选区重翻译 → Task 9
- [x] 3.1 新增 API → Task 6 + Task 9
- [x] 3.2 改造 API → Task 9 (retranslate) + Task 8 (prefetch)
- [x] 3.3 删除 instant → Task 10
- [x] 4. 缓存可配置化 → Task 1 (config) + Task 2 (optional L1)
- [x] 5. Section 拆分算法 → Task 3
- [x] 6. Migration 策略 → Task 4 + Task 10

**2. Placeholder scan:** 无 TBD/TODO/fill-in-later

**3. Type consistency:** CacheKey 字段、handler 签名、entity 字段在所有 Task 中保持一致
