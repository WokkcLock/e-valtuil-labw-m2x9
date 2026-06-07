# 精翻任务断点续传 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 精翻(premium)任务支持断点续传——崩溃/重启后能从上次中断处继续，不需要重头开始。

**Architecture:** 复用 `translation_jobs` 表作为单一状态源。精翻任务对应一行 job，`status` 字段用阶段名（`start` → `bootstrap` → `translating` → `done`/`failed`）驱动生命周期，`checkpoint_json`（原 `workset_json`）存 `CheckpointState`（控制信息 + BootstrapState）。每处理完一个 segment 后存盘，重启时从 checkpoint 恢复。Worker 集成待精翻模块接入主流程时再做，当前仅聚焦 bootstrap 模块内部的断点能力。

**Tech Stack:** Rust, Axum 0.8, Sea-ORM, SQLite, serde_json

---

## File Structure

| File | Action | Responsibility |
|------|--------|----------------|
| `server/migrations/20260607000001_premium_resumable.sql` | Create | 去CHECK约束、删冗余列、改名 workset_json |
| `server/src/entities/translation_jobs.rs` | Modify | `workset_json` → `checkpoint_json` |
| `server/src/entities/novels.rs` | Modify | 删 `premium_status`、`bootstrap_data_json` |
| `server/src/entities/chapters.rs` | Modify | 删 `premium_status` |
| `server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs` | Modify | 新增 `ChapterSegment`、修改 `BootstrapState` |
| `server/src/modules/translation/premium/bootstrap/mod.rs` | Modify | `fetch_chapter_sections` 返回类型 + `do_bootstrap` 断点逻辑 |

---

### Task 1: 数据库迁移

**Files:**
- Create: `server/migrations/20260607000001_premium_resumable.sql`

- [ ] **Step 1: 编写迁移文件**

SQLite 不支持 ALTER TABLE DROP CONSTRAINT，需要重建 translation_jobs 表去掉 `status` 的 CHECK 约束，同时将 `workset_json` 重命名为 `checkpoint_json`。删掉 `novels.premium_status`、`novels.bootstrap_data_json`、`chapters.premium_status`。

```sql
-- 1. translation_jobs: 重建去掉 CHECK 约束，workset_json → checkpoint_json
ALTER TABLE translation_jobs RENAME TO _translation_jobs_old;

CREATE TABLE translation_jobs (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued',
    job_kind TEXT NOT NULL DEFAULT 'prefetch_chapters',
    checkpoint_json TEXT NOT NULL DEFAULT '[]',
    attempt_total INTEGER NOT NULL DEFAULT 0,
    attempt_done INTEGER NOT NULL DEFAULT 0,
    retry_count INTEGER NOT NULL DEFAULT 0,
    max_retries INTEGER NOT NULL DEFAULT 3,
    last_error_code TEXT,
    last_error_message TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    mode TEXT NOT NULL DEFAULT 'fast'
);

INSERT INTO translation_jobs
    SELECT id, user_id, novel_id, status, job_kind,
           workset_json, attempt_total, attempt_done,
           retry_count, max_retries, last_error_code,
           last_error_message, created_at, updated_at, mode
    FROM _translation_jobs_old;

DROP TABLE _translation_jobs_old;

CREATE INDEX idx_jobs_user_status
    ON translation_jobs(user_id, status, created_at DESC);

-- 2. novels: 删 premium_status, bootstrap_data_json
ALTER TABLE novels DROP COLUMN premium_status;
ALTER TABLE novels DROP COLUMN bootstrap_data_json;

-- 3. chapters: 删 premium_status
ALTER TABLE chapters DROP COLUMN premium_status;
```

- [ ] **Step 2: 验证迁移**

Run: `cd server && cargo build`
Expected: 编译成功，迁移文件语法无误。

- [ ] **Step 3: Commit**

```bash
git add server/migrations/20260607000001_premium_resumable.sql
git commit -m "feat(migration): remove CHECK constraints, rename workset_json → checkpoint_json, drop premium_status columns"
```

---

### Task 2: 更新 Sea-ORM Entity

**Files:**
- Modify: `server/src/entities/translation_jobs.rs`
- Modify: `server/src/entities/novels.rs`
- Modify: `server/src/entities/chapters.rs`

- [ ] **Step 1: 更新 translation_jobs entity**

将 `workset_json` 字段名改为 `checkpoint_json`：

```rust
// server/src/entities/translation_jobs.rs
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
    pub checkpoint_json: String,
    pub attempt_total: i64,
    pub attempt_done: i64,
    pub last_error_code: Option<String>,
    pub mode: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 2: 更新 novels entity**

删掉 `premium_status` 和 `bootstrap_data_json` 字段。先读取当前文件确认字段位置再修改。

- [ ] **Step 3: 更新 chapters entity**

删掉 `premium_status` 字段。先读取当前文件确认字段位置再修改。

- [ ] **Step 4: 全局替换 `WorksetJson` → `CheckpointJson`**

jobs.rs 及其他引用 `WorksetJson` 列名的地方全部替换为 `CheckpointJson`。用 grep 确认所有引用位置：

Run: `cd server && grep -rn 'WorksetJson\|workset_json' src/ --include='*.rs'`

逐个文件修改。

- [ ] **Step 5: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功。

- [ ] **Step 6: Commit**

```bash
git add server/src/entities/ server/src/modules/translation/jobs.rs
git commit -m "refactor: update entities for checkpoint_json, remove premium_status from novels/chapters"
```

---

### Task 3: 新增 Rust 类型定义

**Files:**
- Modify: `server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs`
- Modify: `server/src/modules/translation/premium/bootstrap/mod.rs`

- [ ] **Step 1: 在 `bootstrap_agent.rs` 新增 `ChapterSegment` 和 `CheckpointState`**

在文件顶部的 struct 定义区域（`CharacterEntry` 之前）新增：

```rust
use serde::{Serialize, Deserialize};
use schemars::JsonSchema;

/// fetch_chapter_sections 的结构化返回：每个 segment 带源 section ID
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterSegment {
    /// 合并进本段的源 section ID 列表
    pub section_ids: Vec<String>,
    /// 合并后的文本内容
    pub text: String,
}

/// 精翻任务的 checkpoint 快照，存储在 translation_jobs.checkpoint_json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointState {
    /// 当前正在处理的 chapter_id（None = 尚未开始或已完成）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_chapter_id: Option<String>,
    /// 最后一个完成处理的 section_id（用于在 chapter 内定位恢复点）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_completed_section_id: Option<String>,
    /// LLM 分析状态（传给 LLM 时只序列化此字段，控制信息不传入）
    #[serde(default)]
    pub analysis: BootstrapState,
}
```

- [ ] **Step 2: 给 `BootstrapState` 添加 `Default` derive**

确保 `BootstrapState` 可以 `Default` 初始化（用于 checkpoint 的 `#[serde(default)]`）：

```rust
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
pub struct BootstrapState { ... }
```

同样确认 `CharacterEntry` 和 `TerminologyEntry` 有 `Default`（通过已有的 `#[serde(default)]` 在 Vec 上即可，Vec 默认空）。

- [ ] **Step 3: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功。

- [ ] **Step 4: Commit**

```bash
git add server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs
git commit -m "feat: add ChapterSegment and CheckpointState types for premium resumable"
```

---

### Task 4: 重构 `fetch_chapter_sections`

**Files:**
- Modify: `server/src/modules/translation/premium/bootstrap/mod.rs`

- [ ] **Step 1: 修改 `fetch_chapter_sections` 返回类型**

从 `Result<Vec<String>>` 改为 `Result<Vec<ChapterSegment>>`，同时保留 section ID 信息。

关键变更：查询时需要额外取 `chapter_sections.Column::Id`，合并文本的同时记录每段包含的 section ID。

```rust
use super::bootstrap_agent::ChapterSegment;

async fn fetch_chapter_sections(
    &self,
    chapter_id: &str,
    segment_size: usize,
) -> Result<Vec<ChapterSegment>> {
    let rows: Vec<(String, String)> = OrmSection::Entity::find()
        .filter(OrmSection::Column::ChapterId.eq(chapter_id))
        .filter(OrmSection::Column::Status.eq("active"))
        .order_by_asc(OrmSection::Column::SectionIdx)
        .select_only()
        .column(OrmSection::Column::Id)
        .column(OrmSection::Column::SourceText)
        .into_tuple::<(String, String)>()
        .all(&self.db)
        .await?;

    let mut segments: Vec<ChapterSegment> = Vec::new();
    let mut buf = String::new();
    let mut buf_ids: Vec<String> = Vec::new();
    let mut buf_scalars = 0usize;

    for (id, text) in rows {
        let scalars = text.chars().count();

        if scalars >= segment_size {
            if !buf.is_empty() {
                segments.push(ChapterSegment {
                    section_ids: std::mem::take(&mut buf_ids),
                    text: std::mem::take(&mut buf),
                });
                buf_scalars = 0;
            }
            tracing::debug!(chapter_id, scalars, segment_size, "bootstrap: oversized section, single segment");
            segments.push(ChapterSegment {
                section_ids: vec![id],
                text,
            });
            continue;
        }

        if buf_scalars + scalars > segment_size && !buf.is_empty() {
            segments.push(ChapterSegment {
                section_ids: std::mem::take(&mut buf_ids),
                text: std::mem::take(&mut buf),
            });
            buf_scalars = 0;
        }

        if !buf.is_empty() { buf.push('\n'); }
        buf.push_str(&text);
        buf_scalars += scalars;
        buf_ids.push(id);
    }
    if !buf.is_empty() {
        segments.push(ChapterSegment {
            section_ids: buf_ids,
            text: buf,
        });
    }

    tracing::debug!(
        chapter_id,
        segment_count = segments.len(),
        segment_size,
        "bootstrap: chapter split into segments"
    );
    Ok(segments)
}
```

- [ ] **Step 2: 更新 `do_bootstrap` 适配新的 `Vec<ChapterSegment>` 类型**

当前 `do_bootstrap` 将 `Vec<String>` 传给 `agent.run_chapter()`。改为 `Vec<ChapterSegment>` 后需要从 segment 取 `.text`。同时需要检查 `run_chapter` 的签名——如果它接收 `Vec<String>`，可以临时做 `.iter().map(|s| s.text.clone()).collect()` 过渡，后续 Task 5 再深度集成。

```rust
pub async fn do_bootstrap(&self, novel_id: &str) -> Result<Option<BootstrapAnalysis>> {
    let segment_size = self.llm_client.segment_size;
    let mut agent = BootStrapAgent::new(Arc::clone(&self.llm_client));

    for chapter_id in self.sampled_chapter_ids(novel_id, 15).await? {
        let segments = self.fetch_chapter_sections(&chapter_id, segment_size).await?;
        if segments.is_empty() {
            tracing::debug!(chapter_id, "bootstrap: chapter has no sections, skipping");
            continue;
        }
        let texts: Vec<String> = segments.iter().map(|s| s.text.clone()).collect();
        agent.run_chapter(texts).await?;
    }

    let analysis = agent.build_bootstrap_analysis();
    tracing::debug!(novel_id, has_result = analysis.is_some(), "bootstrap: complete");
    Ok(analysis)
}
```

- [ ] **Step 3: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功。

- [ ] **Step 4: Commit**

```bash
git add server/src/modules/translation/premium/bootstrap/mod.rs
git commit -m "refactor(bootstrap): fetch_chapter_sections returns ChapterSegment with section IDs"
```

---

### Task 5: Bootstrap 断点存盘与恢复

**Files:**
- Modify: `server/src/modules/translation/premium/bootstrap/mod.rs`

这是核心变更。`do_bootstrap` 改为支持从 checkpoint 恢复，每处理完一个 segment 后存盘。

- [ ] **Step 1: 新增 `save_checkpoint` 辅助函数**

在 `impl BootStrapNode` 块内新增：

```rust
/// 将 CheckpointState 序列化后写入 translation_jobs.checkpoint_json
async fn save_checkpoint(
    db: &DatabaseConnection,
    job_id: &str,
    state: &CheckpointState,
) -> Result<()> {
    let json = serde_json::to_string(state)?;
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::CheckpointJson,
            sea_orm::sea_query::Expr::value(json),
        )
        .col_expr(
            entities::translation_jobs::Column::UpdatedAt,
            sea_orm::sea_query::Expr::value(now),
        )
        .filter(entities::translation_jobs::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}
```

- [ ] **Step 2: 新增 `load_checkpoint` 辅助函数**

```rust
/// 从 translation_jobs.checkpoint_json 反序列化 CheckpointState
fn load_checkpoint(json: &str) -> Result<CheckpointState> {
    if json.is_empty() || json == "[]" || json == "null" {
        return Ok(CheckpointState::default());
    }
    Ok(serde_json::from_str(json)?)
}
```

- [ ] **Step 3: 重写 `do_bootstrap` 支持断点续传**

```rust
/// 执行 bootstrap，支持从 checkpoint 恢复。
/// `job` 是当前的 translation_jobs 行，`checkpoint_json` 存 CheckpointState。
pub async fn do_bootstrap(&self, job: &entities::translation_jobs::Model) -> Result<()> {
    let segment_size = self.llm_client.segment_size;
    let novel_id = &job.novel_id;

    // 恢复 checkpoint
    let mut checkpoint = load_checkpoint(&job.checkpoint_json)?;
    let mut agent = BootStrapAgent::new_with_state(Arc::clone(&self.llm_client), checkpoint.analysis.clone());

    let chapter_ids: Vec<String> = self.sampled_chapter_ids(novel_id, 15).await?.collect();
    let skip_to = checkpoint.current_chapter_id.as_deref();

    for chapter_id in chapter_ids {
        // 如果有恢复锚点，跳过已完成的章节
        if let Some(skip_id) = skip_to {
            if skip_id != chapter_id {
                tracing::debug!(chapter_id, "bootstrap: skipping completed chapter");
                continue;
            }
        }

        let segments = self.fetch_chapter_sections(&chapter_id, segment_size).await?;
        if segments.is_empty() {
            tracing::debug!(chapter_id, "bootstrap: chapter has no sections, skipping");
            continue;
        }

        // 更新 checkpoint 标记当前 chapter
        checkpoint.current_chapter_id = Some(chapter_id.clone());

        // 找到恢复起始 segment（如果有 last_completed_section_id）
        let start_idx = checkpoint
            .last_completed_section_id
            .as_ref()
            .and_then(|last_id| {
                segments.iter().position(|seg| seg.section_ids.contains(last_id))
            })
            .map(|idx| idx + 1)
            .unwrap_or(0);

        for seg in &segments[start_idx..] {
            agent.run_section(seg.text.clone()).await?;

            // 更新 checkpoint 并存盘
            checkpoint.analysis = agent.state().clone();
            checkpoint.last_completed_section_id = seg.section_ids.last().cloned();
            Self::save_checkpoint(&self.db, &job.id, &checkpoint).await?;
        }

        // 本章完成：清除 section 锚点
        checkpoint.last_completed_section_id = None;
        Self::save_checkpoint(&self.db, &job.id, &checkpoint).await?;
    }

    tracing::info!(novel_id, "bootstrap: complete");
    Ok(())
}
```

> **注意：** 此步骤要求 `BootStrapAgent` 暴露 `new_with_state(db, state)` 构造器和 `state()` 访问器。见 Step 4。

- [ ] **Step 4: 给 `BootStrapAgent` 新增构造器和状态访问器**

在 `bootstrap_agent.rs` 的 `impl BootStrapAgent` 块中：

```rust
impl BootStrapAgent {
    pub fn new(llm: Arc<LlmClient>) -> Self {
        Self {
            llm,
            state: BootstrapState::default(),
        }
    }

    /// 从已有的 BootstrapState 恢复（断点续传）
    pub fn new_with_state(llm: Arc<LlmClient>, state: BootstrapState) -> Self {
        Self { llm, state }
    }

    /// 获取当前分析状态的引用（用于 checkpoint 存盘）
    pub fn state(&self) -> &BootstrapState {
        &self.state
    }

    // ... existing run_chapter, run_section methods ...
}
```

同时需要将 `run_chapter` 拆分或新增 `run_section` 公开方法（如果尚不存在），使 `do_bootstrap` 能逐 segment 调用。检查 `BootStrapAgent` 现有的 `run_chapter` 实现来确认拆分策略。

- [ ] **Step 5: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功。

- [ ] **Step 6: Commit**

```bash
git add server/src/modules/translation/premium/bootstrap/
git commit -m "feat(bootstrap): add checkpoint save/resume for premium bootstrap phase"
```

---

## Self-Review

**Spec 覆盖检查：**

| 需求 | 对应 Task |
|------|-----------|
| 去 CHECK 约束 | Task 1 |
| workset_json → checkpoint_json | Task 1 + Task 2 |
| 删 novels.premium_status | Task 1 + Task 2 |
| 删 novels.bootstrap_data_json | Task 1 + Task 2 |
| 删 chapters.premium_status | Task 1 + Task 2 |
| ChapterSegment + section_ids | Task 3 + Task 4 |
| CheckpointState（控制信息 + analysis）| Task 3 |
| fetch_chapter_sections 返回类型 | Task 4 |
| 每 segment 完成后存盘 | Task 5 |
| 从 checkpoint 恢复继续 | Task 5 |

**不在当前范围（精翻接入主流程时再做）：** Worker 精翻分支、启动恢复 premium job、status 阶段名驱动。

**Placeholder 扫描：** 无 TBD/TODO。

**类型一致性：** `CheckpointState`、`ChapterSegment` 在 Task 3 定义，Task 4-5 使用，命名和字段一致。`checkpoint_json` 在 entity 和迁移中统一。
