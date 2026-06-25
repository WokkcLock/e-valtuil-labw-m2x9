# Premium Pipeline 断点重启与失败自愈 — 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
>
> **提交策略**：本计划遵循用户约定——**不自动 git commit**。每个 Task 末尾的「Checkpoint」是建议提交点，是否提交由用户显式决定。

**Goal:** 让 premium pipeline（bootstrap + 翻译）支持从 `chapter_sections` 数据状态驱动的 segment 级断点续跑与失败自愈。

**Architecture:** 方案 C —— 进度=数据状态。翻译进度不进 `checkpoint_json`，靠 `chapter_sections.translation_status`（`no_translate/translating/translated/failed`）驱动；`checkpoint_json` 只保留 bootstrap 的 `CheckpointState`；`PremiumPipeline::resume` 是唯一续跑核心，`int_run` 和未来的自动扫描都调它。

**Tech Stack:** Rust + Axum + Sea-ORM + SQLite + tokio；测试用 in-memory/tempfile SQLite + 现有 `db::init_db`。

**Spec:** `docs/superpowers/specs/2026-06-26-premium-checkpoint-resume-design.md`

---

## File Structure

| 文件 | 责任 | 改动 |
|------|------|------|
| `src/contants/mod.rs` | 状态字符串常量 | 新增 `chapter_section_status::TRANSLATING/TRANSLATED/FAILED`、`premium_job_status::TRANSLATING` |
| `src/modules/translation/premium/mod.rs` | pipeline 入口 + 续跑核心 | 新增 `resume` / `ResumeOptions` / job 查询 helpers |
| `src/modules/translation/premium/orchestrator.rs` | 翻译编排 | `run_chapter_loop`→`resume_chapter_loop`；`translate_chapter` 段级落库 |
| `src/modules/translation/premium/bootstrap/mod.rs` | bootstrap 编排 | `do_bootstrap` 接收 job；`finish_bootstrap` 幂等；删 `init_checkpoint` |
| `src/modules/translation/premium/bootstrap/bootstrap_agent.rs` | `CheckpointState` | 不变 |
| `examples/premium.rs` | example 入口 | `clear_run`/`int_run` 改调 `resume` |
| `src/modules/translation/premium/mod.rs` 内 `#[cfg(test)]` | DB 测试 helper | 新增 in-memory DB fixture |

---

## Task 1: 补齐状态常量

**Files:**
- Modify: `src/contants/mod.rs:9-20`

- [ ] **Step 1: 加常量定义**

在 `src/contants/mod.rs` 的 `chapter_section_status` 和 `premium_job_status` 模块补常量（不动现有拼写，避免 scope 膨胀）：

```rust
pub mod chapter_section_status {
    pub const NO_TRANSLATE: &str = "no_translate";
    pub const TRANSLATE_RUNNING: &str = "tranlate_running";   // 保留（旧值，不新增引用）
    pub const TRANSLATE_DONE: &str = "translate_done";          // 保留
    // —— 新增（本 spec 使用）——
    pub const TRANSLATING: &str = "translating";
    pub const TRANSLATED: &str = "translated";
    pub const FAILED: &str = "failed";
}

pub mod premium_job_status {
    pub const BOOTSRAP: &str = "bootstrap";   // 保留现有拼写，现有代码引用
    pub const RUNNING: &str = "running";       // 保留（弃用，不再新增引用）
    pub const DONE: &str = "done";
    // —— 新增 ——
    pub const TRANSLATING: &str = "translating";
}
```

- [ ] **Step 2: 验证编译**

Run: `cargo build`
Expected: 编译通过（纯常量新增）。

- [ ] **Step 3: Checkpoint**（建议提交点）

---

## Task 2: DB 测试 helper

后续 DB 相关测试（Task 3/5/6/7）需要干净的 in-memory/tempfile DB + 已跑 migration。先搭 helper。

**Files:**
- Modify: `src/modules/translation/premium/mod.rs`（加 `#[cfg(test)] mod test_support`）

- [ ] **Step 1: 写测试 helper**

在 `src/modules/translation/premium/mod.rs` 末尾加：

```rust
#[cfg(test)]
mod test_support {
    use sea_orm::DatabaseConnection;
    use elab_server::db;

    /// 建一个跑过 migration 的临时 DB（文件型，测试结束手动清理或用唯一名）。
    /// 用纳秒级唯一路径避免测试间互相污染。
    pub async fn setup_test_db() -> DatabaseConnection {
        let path = format!("tmp-dir/test_{}.db", std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let url = format!("sqlite:{}?mode=rwc", path);
        let db = db::init_db(&url).await.expect("init test db");
        // 测试结束清理（best-effort）
        // 注：进程结束时 tmp-dir 可清理；此处不阻塞
        db
    }
}
```

- [ ] **Step 2: 写一个 smoke 测试验证 helper 可用**

```rust
#[cfg(test)]
mod test_support_tests {
    use super::test_support::setup_test_db;
    use elab_server::entities::novels;

    #[tokio::test]
    async fn setup_test_db_runs_migrations() {
        let db = setup_test_db().await;
        // 能插入并查回一条 novel，说明 migration 已跑
        let now = chrono::Utc::now().timestamp();
        let am = novels::ActiveModel {
            id: sea_orm::ActiveValue::Set("n_test_smoke".into()),
            user_id: sea_orm::ActiveValue::Set("u".into()),
            // ... 其余必填字段用 Default/合理值（参考 examples/premium.rs import_epub）
            // 关键：能 insert 即证明表结构就绪
            ..Default::default()
        };
        // 注：若 ActiveModel 不能 ..Default::default()，按 examples/premium.rs 逐字段填
        let _ = novels::Entity::insert(novels::ActiveModel {
            id: sea_orm::ActiveValue::Set("n_test_smoke".into()),
            ..am
        }).exec(&db).await;
        let one = novels::Entity::find_by_id("n_test_smoke").one(&db).await.unwrap();
        assert!(one.is_some());
    }
}
```

> 若 `novels::ActiveModel` 不支持 `..Default::default()`，按 `examples/premium.rs:import_epub` 的字段逐一填全（参考其 ActiveModel 块）。

- [ ] **Step 3: 跑测试**

Run: `cargo test --lib setup_test_db_runs_migrations`
Expected: PASS（migration 跑通、表可写可查）。

- [ ] **Step 4: Checkpoint**

---

## Task 3: finish_bootstrap 幂等

**Files:**
- Modify: `src/modules/translation/premium/bootstrap/mod.rs`（`finish_bootstrap` 约 304-398）

- [ ] **Step 1: 写失败测试（调两次 finish_bootstrap，glossary 不翻倍）**

在 `bootstrap/mod.rs` 加 `#[cfg(test)]`：

```rust
#[cfg(test)]
mod finish_bootstrap_tests {
    use super::*;
    use crate::modules::translation::premium::bootstrap_agent::{CheckpointState, BootstrapState, CharacterEntry};
    use crate::entities::glossary_entries as OrmGlossary;

    fn state_with_chars() -> BootstrapState {
        BootstrapState {
            source_language: "Japanese".into(),
            style_notes: "test style".into(),
            characters: vec![CharacterEntry {
                name: "テスト".into(), role: "protagonist".into(),
                traits: "t".into(), aliases: vec![],
            }],
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn finish_bootstrap_is_idempotent() {
        let db = crate::modules::translation::premium::test_support::setup_test_db().await;
        // 建一个 novel + job（最小 fixture）
        // ... 插入 novels 行（参考 examples/premium.rs）
        let novel_id = "n_test_idem";
        // 插 novel（必填字段略，参考 import_epub）

        let node = make_node(db.clone());  // 辅助：构造 BootStrapNode（db + mock llm_client + config）
        let cp = CheckpointState { analysis: state_with_chars(), ..Default::default() };

        node.finish_bootstrap("job_test".into(), cp.clone(), novel_id).await.unwrap();
        node.finish_bootstrap("job_test".into(), cp, novel_id).await.unwrap();  // 第二次

        let count = OrmGlossary::Entity::find()
            .filter(OrmGlossary::Column::ScopeId.eq(novel_id))
            .filter(OrmGlossary::Column::Origin.eq(glossary_origin::BOOTSTRAP_AGENT))
            .count(&db).await.unwrap();
        assert_eq!(count, 2, "调两次应只剩 2 条（文风+角色），不应翻倍为 4");
    }
}
```

> `make_node` 辅助：构造 `BootStrapNode { db, llm_client: Arc<虚值), config: Arc(虚值) }`——因为 finish_bootstrap 不调 LLM，llm_client/config 可用最简构造。若 BootStrapNode 字段私有难构造，把 `finish_bootstrap` 的 DB 操作抽成自由函数 `persist_bootstrap_result(&db, ...)` 使其独立可测。

- [ ] **Step 2: 跑测试验证失败**

Run: `cargo test --lib finish_bootstrap_is_idempotent`
Expected: FAIL（当前 insert 翻倍，count==4）。

- [ ] **Step 3: 改 finish_bootstrap 实现幂等**

在 `finish_bootstrap` 开头（update job status 之前）加清旧 glossary，并把 status 改成 `translating`：

```rust
async fn finish_bootstrap(&self, job_id: String, checkpoint: CheckpointState, novel_id: &str) -> Result<()> {
    let now_ts = chrono::Utc::now().timestamp();

    // —— 幂等：先清同 novel + bootstrap 产出的旧 glossary，再插入 ——
    OrmGlossaryEntry::Entity::delete_many()
        .filter(OrmGlossaryEntry::Column::ScopeType.eq(glossary_scope_type::NOVEL))
        .filter(OrmGlossaryEntry::Column::ScopeId.eq(novel_id))
        .filter(OrmGlossaryEntry::Column::Origin.eq(glossary_origin::BOOTSTRAP_AGENT))
        .exec(&self.db)
        .await?;

    // —— status 改为 translating（不再是 running）——
    OrmTranslationJob::Entity::update_many()
        .col_expr(OrmTranslationJob::Column::Status, Expr::value(premium_job_status::TRANSLATING))
        .col_expr(OrmTranslationJob::Column::UpdatedAt, Expr::value(now_ts))
        .filter(OrmTranslationJob::Column::Id.eq(&job_id))
        .exec(&self.db)
        .await?;

    // —— 后续 insert 文风 / 角色 glossary（现有逻辑不变）——
    let mut analysis_state = checkpoint.analysis;
    // ... 现有 base_glossary / character_glossary insert 逻辑保持
    Ok(())
}
```

- [ ] **Step 4: 跑测试验证通过**

Run: `cargo test --lib finish_bootstrap_is_idempotent`
Expected: PASS（count==2）。

- [ ] **Step 5: Checkpoint**

---

## Task 4: do_bootstrap 接收 job 参数（职责上移）

`init_checkpoint`（查/建 job）逻辑上移到 `resume`。`do_bootstrap` 接收已确定的 job。

**Files:**
- Modify: `src/modules/translation/premium/bootstrap/mod.rs`（`do_bootstrap` + 删 `init_checkpoint`）

- [ ] **Step 1: 改 do_bootstrap 签名，接收 job**

```rust
/// 接收已由 resume 创建/定位的 job，不再内部查建。
pub async fn do_bootstrap(&self, job: &OrmTranslationJob::Model, novel_id: &str) -> Result<()> {
    let bootstrap_segment_size = self.llm_client.bootstrap_segment_size;
    tracing::debug!(novel_id, bootstrap_segment_size, "bootstrap: start");

    OrmChapter::Entity::update_many()
        .col_expr(OrmChapter::Column::TranslationStatus, chapter_status::PREMIUM_TRANSLATE_RUNNING.into())
        .filter(OrmChapter::Column::NovelId.eq(novel_id))
        .exec(&self.db).await?;

    let job_id = job.id.clone();
    let mut checkpoint: CheckpointState = parse_checkpoint_json_str(&job.checkpoint_json)
        .unwrap_or_default();  // 空 checkpoint_json 时用默认（首次）
    let mut agent = BootStrapAgent::new(Arc::clone(&self.llm_client), Arc::clone(&self.config));

    // ... 后续 chapter 循环 + segment 续跑逻辑不变（用 job_id 调 save_checkpoint）
    // 末尾调 finish_bootstrap(job_id, checkpoint, novel_id)
}
```

- [ ] **Step 2: 删除 init_checkpoint**

删除 `init_checkpoint` 方法（其查/建逻辑移到 Task 7 的 `get_or_create_job`）。`parse_checkpoint_json_str` 保留（do_bootstrap 用）。

- [ ] **Step 3: 临时调整现有调用方（examples/premium.rs clear_run 走 resume 之前，先让编译通过）**

在 `premium/mod.rs` 加临时桥接（Task 7 会替换为 resume）：

```rust
/// 临时：建 job + 调 do_bootstrap（Task 7 由 resume 取代）
pub async fn bootstrap(&self, novel_id: &str) -> AppResult<()> {
    let node = BootStrapNode::new(self.db.clone(), Arc::clone(&self.llm_client), Arc::clone(&self.config));
    // 复用 init_checkpoint 的建 job 逻辑（临时内联，Task 7 上移到 get_or_create_job）
    let job = node.get_or_create_job_for_bootstrap(novel_id).await?;
    node.do_bootstrap(&job, novel_id).await?;
    Ok(())
}
```

> `get_or_create_job_for_bootstrap` 是 Task 7 `get_or_create_job` 的前身，先放 bootstrap/mod.rs。

- [ ] **Step 4: 验证编译 + 现有行为**

Run: `cargo build && cargo test --lib`
Expected: 编译通过，现有 42 测试不破。

- [ ] **Step 5: Checkpoint**

---

## Task 5: translate_chapter 段级落库

**Files:**
- Modify: `src/modules/translation/premium/orchestrator.rs`（`translate_chapter`）

- [ ] **Step 1: 写失败测试（翻译一段后 section 落库）**

在 `orchestrator.rs` 加测试。用一个返回固定译文的 stub `TranslatorAgent`（避免调 LLM）：

```rust
#[cfg(test)]
mod translate_chapter_tests {
    use super::*;
    // stub：translate 返回固定 TranslationOutput，不调 LLM
    // 注：TranslatorAgent::translate 非 trait，难 stub。
    // 替代方案：把 translate_chapter 的"落库"逻辑抽成纯函数 verify_and_persist(&db, &out, &segment)，
    // 对该纯函数测段级落库。

    #[tokio::test]
    async fn persist_segment_updates_section_status() {
        let db = crate::modules::translation::premium::test_support::setup_test_db().await;
        // 插 1 章 + 2 section（参考 import_epub）
        // 调 persist_segment(&db, &out, &["s1","s2"]) —— out 含 2 section 译文
        // 断言：chapter_sections.translation_text 已写、status=translated
    }
}
```

> **重构前提**：把 `translate_chapter` 里"对 out.sections 逐个 UPDATE chapter_sections"抽成独立函数 `persist_segment(db, segment_section_ids, out) -> Result<()>`，使其可独立测试（不依赖 LLM）。

- [ ] **Step 2: 跑测试验证失败**

Run: `cargo test --lib persist_segment_updates_section_status`
Expected: FAIL（persist_segment 尚未抽出）。

- [ ] **Step 3: 抽 persist_segment + 改 translate_chapter 落库**

```rust
/// 把一段的译文逐 section 落库：translation_text + status=translated。
async fn persist_segment(
    db: &DatabaseConnection,
    out: &TranslationOutput,
) -> AppResult<()> {
    use crate::entities::chapter_sections;
    for s in &out.sections {
        chapter_sections::Entity::update_many()
            .col_expr(chapter_sections::Column::TranslationText, Expr::value(s.translation.clone()))
            .col_expr(chapter_sections::Column::TranslationStatus, Expr::value(chapter_section_status::TRANSLATED))
            .filter(chapter_sections::Column::Id.eq(&s.id))
            .exec(db).await?;
    }
    Ok(())
}

/// 段失败：标该段 sections=failed
async fn mark_segment_failed(
    db: &DatabaseConnection,
    section_ids: &[String],
) -> AppResult<()> {
    use crate::entities::chapter_sections;
    chapter_sections::Entity::update_many()
        .col_expr(chapter_sections::Column::TranslationStatus, Expr::value(chapter_section_status::FAILED))
        .filter(chapter_sections::Column::Id.is_in(section_ids.to_vec()))
        .exec(db).await?;
    Ok(())
}
```

在 `translate_chapter` 的 segment 循环里：
```rust
let mut out = match self.translator.translate(...).await {
    Ok(o) => o,
    Err(e) => {
        tracing::warn!(error = %e, "translate segment failed");
        self.mark_segment_failed(&self.db, &segment.section_ids()).await.ok();
        chapter_failed = true;
        continue;   // ← 不再 break，继续下一段
    }
};
// ... QA/repair 循环（不变）...
self.persist_segment(&self.db, &out).await?;
```

- [ ] **Step 4: 跑测试验证通过**

Run: `cargo test --lib persist_segment`
Expected: PASS。

- [ ] **Step 5: Checkpoint**

---

## Task 6: resume_chapter_loop 续跑逻辑

**Files:**
- Modify: `src/modules/translation/premium/orchestrator.rs`（`run_chapter_loop` → `resume_chapter_loop`，`translate_chapter` 加 section 过滤）

- [ ] **Step 1: 写失败测试（跳过已 translated 章 + section 过滤）**

```rust
#[cfg(test)]
mod resume_tests {
    #[tokio::test]
    async fn skips_translated_chapters() {
        // 建库：2 章，chapter0=translated（sections 全 translated），chapter1=no_translate
        // 调 resume_chapter_loop
        // 断言：chapter0 的 sections 译文未被改动；chapter1 被处理
    }

    #[tokio::test]
    async fn filters_completed_sections_in_partial_chapter() {
        // 建库：1 章 4 section，前 2 个 translated、后 2 个 no_translate
        // 调 resume_chapter_loop
        // 断言：只对后 2 个 section 调 translate；segment 只含后 2 个
    }

    #[tokio::test]
    async fn translating_treated_as_pending() {
        // 1 章 2 section：s0=translated, s1=translating
        // 断言：s1 被纳入待翻译（status IN 查询包含 translating）
    }
}
```

> stub LLM：把 `resume_chapter_loop` 的"调 translator"抽成可注入的闭包/trait，测试时注入 stub 返回固定译文。或对 `TranslatorAgent` 抽 trait `Translator`（TranslatorAgent 实现它，测试用 FakeTranslator）。

- [ ] **Step 2: 跑测试验证失败**

Run: `cargo test --lib resume_tests`
Expected: FAIL。

- [ ] **Step 3: 改 translate_chapter 加 section 过滤 + 重划分**

```rust
async fn translate_chapter(&self, chapter_id: &str) -> AppResult<()> {
    // ... 查 chapter / novel_id / book_prefix / chapter_prefix（不变）...

    self.set_chapter_status(chapter_id, chapter_status::TRANSLATING).await?;

    // 加载 sections，只取待翻译的（no_translate + translating）
    let all_sections: Vec<chapter_sections::Model> = chapter_sections::Entity::find()
        .filter(chapter_sections::Column::ChapterId.eq(chapter_id))
        .order_by_asc(chapter_sections::Column::SectionIdx)
        .all(&self.db).await?;
    let pending: Vec<(usize, String, String)> = all_sections.iter()
        .filter(|s| matches!(s.translation_status.as_str(),
            chapter_section_status::NO_TRANSLATE | chapter_section_status::TRANSLATING))
        .map(|s| (s.section_idx as usize, s.id.clone(), s.source_text.clone()))
        .collect();

    if pending.is_empty() {
        // 全部已 translated/failed → 汇总章状态
        self.finalize_chapter_status(chapter_id).await?;
        return Ok(());
    }

    let segments = split_into_segments(&pending, self.translation_segment_size);

    // left_context：取该章最后一个 translated section 的译文（段间衔接）
    let mut left_context: Option<String> = all_sections.iter()
        .filter(|s| s.translation_status == chapter_section_status::TRANSLATED)
        .last().and_then(|s| s.translation_text.clone().filter(|t| !t.is_empty()));

    let mut chapter_failed = false;
    for segment in &segments {
        let mut out = match self.translator.translate(segment, &book_prefix, &chapter_prefix, left_context.as_deref(), None).await {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(error = %e, "translate segment failed");
                self.mark_segment_failed(&self.db, &segment.section_ids()).await.ok();
                chapter_failed = true;
                continue;
            }
        };
        // ... QA/repair 循环（不变）...
        self.persist_segment(&self.db, &out).await?;
        left_context = out.sections.last().map(|s| s.translation.clone());
    }

    self.finalize_chapter_status(chapter_id).await?;  // 汇总 translated/qa_failed
    Ok(())
}

/// 按章内 section 状态汇总：全 translated→translated；否则 qa_failed。
/// 并从 sections 拼接 chapters.translation_text（reader 兼容）。
async fn finalize_chapter_status(&self, chapter_id: &str) -> AppResult<()> {
    use crate::entities::{chapters, chapter_sections};
    let secs: Vec<chapter_sections::Model> = chapter_sections::Entity::find()
        .filter(chapter_sections::Column::ChapterId.eq(chapter_id))
        .order_by_asc(chapter_sections::Column::SectionIdx)
        .all(&self.db).await?;
    let any_failed = secs.iter().any(|s| s.translation_status == chapter_section_status::FAILED);
    let any_pending = secs.iter().any(|s| matches!(s.translation_status.as_str(),
        chapter_section_status::NO_TRANSLATE | chapter_section_status::TRANSLATING));
    let status = if any_pending { chapter_status::TRANSLATING }
                 else if any_failed { chapter_status::QA_FAILED }
                 else { chapter_status::TRANSLATED };
    let text = secs.iter().filter_map(|s| s.translation_text.clone())
                   .collect::<Vec<_>>().join("\n\n");
    chapters::Entity::update_many()
        .col_expr(chapters::Column::TranslationText, Expr::value(text))
        .col_expr(chapters::Column::TranslationStatus, Expr::value(status))
        .filter(chapters::Column::Id.eq(chapter_id))
        .exec(&self.db).await?;
    Ok(())
}
```

把 `run_chapter_loop` 改名 `resume_chapter_loop`，加跳过：
```rust
pub async fn resume_chapter_loop(&self, novel_id: &str) -> AppResult<()> {
    let chapters = self.load_chapters_in_order(novel_id).await?;
    for chapter in chapters {
        if chapter.translation_status == chapter_status::TRANSLATED { continue; }  // 跳过已完成
        if let Err(e) = self.translate_chapter(&chapter.id).await {
            tracing::warn!(chapter_id = %chapter.id, error = %e, "translate_chapter failed, skipping");
        }
    }
    Ok(())
}
```

- [ ] **Step 4: 跑测试验证通过**

Run: `cargo test --lib resume_tests`
Expected: PASS。

- [ ] **Step 5: Checkpoint**

---

## Task 7: PremiumPipeline::resume + 入口统一

**Files:**
- Modify: `src/modules/translation/premium/mod.rs`（新增 `resume` + helpers）
- Modify: `src/modules/translation/premium/bootstrap/mod.rs`（`get_or_create_job` 上移）
- Modify: `examples/premium.rs`（`clear_run`/`int_run` 调 resume）

- [ ] **Step 1: 写 resume 分流测试**

```rust
#[cfg(test)]
mod resume_dispatch_tests {
    #[tokio::test]
    async fn resume_no_job_runs_full_pipeline() {
        // 空库 + mock pipeline：调 resume(new novel_id)
        // 断言：建了 job(bootstrap)，跑了 bootstrap + 翻译
    }
    #[tokio::test]
    async fn resume_done_skips_bootstrap() {
        // 建库：job=done，所有章 translated
        // 断言：bootstrap 未被调用（用计数 stub），翻译未改动
    }
    #[tokio::test]
    async fn resume_translating_skips_bootstrap() {
        // job=translating
        // 断言：bootstrap 未调，直接进翻译续跑
    }
}
```

> stub：`BootStrapNode::do_bootstrap` 和 `Orchestrator::resume_chapter_loop` 需可注入计数。若难注入，对 `resume` 抽 trait 或把 bootstrap/translation 调用抽成闭包参数。

- [ ] **Step 2: 跑测试验证失败**

Run: `cargo test --lib resume_dispatch_tests`
Expected: FAIL（resume 未实现）。

- [ ] **Step 3: 实现 resume + helpers**

在 `premium/mod.rs`：

```rust
pub struct ResumeOptions {
    pub retry_failed: bool,
}
impl Default for ResumeOptions {
    fn default() -> Self { Self { retry_failed: false } }
}

impl PremiumPipeline {
    pub async fn resume(&self, novel_id: &str, options: &ResumeOptions) -> AppResult<()> {
        // 1. failed 策略
        if options.retry_failed {
            self.reset_failed_sections(novel_id).await?;
        }
        // 2. 是否需要 bootstrap
        let job_status = self.find_premium_job_status(novel_id).await?;
        if matches!(job_status.as_deref(), None | Some(premium_job_status::BOOTSRAP)) {
            let node = BootStrapNode::new(self.db.clone(), Arc::clone(&self.llm_client), Arc::clone(&self.config));
            let job = node.get_or_create_job(novel_id).await?;   // 上移自 Task 4
            node.do_bootstrap(&job, novel_id).await?;            // 完成时 status→translating
        }
        // 3. 翻译续跑（幂等）
        let orch = Orchestrator::new(self.db.clone(), Arc::clone(&self.llm_client), Arc::clone(&self.config));
        orch.resume_chapter_loop(novel_id).await?;
        // 4. mark done
        if self.all_chapters_settled(novel_id).await? {
            self.mark_job_done(novel_id).await?;
        }
        Ok(())
    }

    async fn find_premium_job_status(&self, novel_id: &str) -> AppResult<Option<String>> {
        use crate::entities::translation_jobs as J;
        let job = J::Entity::find()
            .filter(J::Column::NovelId.eq(novel_id))
            .filter(J::Column::JobKind.eq("premium"))
            .one(&self.db).await?;
        Ok(job.map(|j| j.status))
    }

    async fn reset_failed_sections(&self, novel_id: &str) -> AppResult<()> {
        use crate::entities::chapter_sections as S;
        S::Entity::update_many()
            .col_expr(S::Column::TranslationStatus, Expr::value(chapter_section_status::NO_TRANSLATE))
            .filter(S::Column::NovelId.eq(novel_id))
            .filter(S::Column::TranslationStatus.eq(chapter_section_status::FAILED))
            .exec(&self.db).await?;
        Ok(())
    }

    async fn all_chapters_settled(&self, novel_id: &str) -> AppResult<bool> {
        use crate::entities::chapters as C;
        let unsettled = C::Entity::find()
            .filter(C::Column::NovelId.eq(novel_id))
            .filter(C::Column::TranslationStatus.is_in(vec![
                chapter_status::NO_TRANSLATE.to_string(),
                chapter_status::TRANSLATING.to_string(),
            ]))
            .count(&self.db).await?;
        Ok(unsettled == 0)
    }

    async fn mark_job_done(&self, novel_id: &str) -> AppResult<()> {
        use crate::entities::translation_jobs as J;
        let now = chrono::Utc::now().timestamp();
        J::Entity::update_many()
            .col_expr(J::Column::Status, Expr::value(premium_job_status::DONE))
            .col_expr(J::Column::UpdatedAt, Expr::value(now))
            .filter(J::Column::NovelId.eq(novel_id))
            .filter(J::Column::JobKind.eq("premium"))
            .exec(&self.db).await?;
        Ok(())
    }
}
```

> `BootStrapNode::get_or_create_job`：把原 `init_checkpoint` 的"查 status=bootstrap 的 job / 否则新建"逻辑改造——resume 已决定需要 bootstrap，所以 get_or_create_job 只"查同 novel 的 premium job，无则建 status=bootstrap"，不再 filter status。

- [ ] **Step 4: 改 examples/premium.rs 入口调 resume**

```rust
async fn clear_run() -> Result<()> {
    let epub_path = Path::new("tmp-dir/exac.epub");
    let db = init_db(true).await?;
    let novel_id = import_epub(&db, epub_path).await?;
    let (config, llm_client) = init_dep_mid()?;
    let pipeline = PremiumPipeline::new(db, Arc::new(config), Arc::new(llm_client));
    pipeline.resume(&novel_id, &ResumeOptions::default()).await?;
    Ok(())
}

async fn int_run(novel_id: &str) -> Result<()> {
    let db = init_db(false).await?;
    let (config, llm_client) = init_dep_mid()?;
    let pipeline = PremiumPipeline::new(db, Arc::new(config), Arc::new(llm_client));
    pipeline.resume(novel_id, &ResumeOptions { retry_failed: true }).await?;
    Ok(())
}
```

- [ ] **Step 5: 跑测试 + 编译**

Run: `cargo test --lib && cargo build --example premium`
Expected: 全部 PASS + 编译通过。

- [ ] **Step 6: Checkpoint**

---

## Self-Review 笔记

**Spec 覆盖**：
- 三层状态机 → Task 1（常量）+ Task 5/6（section/chapter 流转）
- resume 复用核心 → Task 7
- 翻译续跑 + 段级落库 → Task 5/6
- bootstrap 幂等（glossary 先删后插 + status translating）→ Task 3
- do_bootstrap 接收 job → Task 4
- 入口统一 → Task 7 Step 4
- 错误处理分层（failed 不阻塞）→ Task 5 Step 3（continue 代替 break）
- 测试策略 → 每个 Task 的 TDD step + Task 2 DB helper

**已知简化**：
- TranslatorAgent 非 trait，测试难 stub。Task 5/6 提供"抽纯函数 persist_segment"和"抽 Translator trait"两条路，执行时按实际阻力选一条。
- `get_or_create_job` 在 Task 4 先放 bootstrap/mod.rs 作前身（`get_or_create_job_for_bootstrap`），Task 7 上移到 resume 调用路径。

**未覆盖（明确排除，见 spec §2）**：glossary 唯一键、自动扫描入口、premium 接入 worker。
