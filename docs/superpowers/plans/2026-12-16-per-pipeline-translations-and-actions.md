# 流水线隔离：按流水线存储译文 + 流水线自定义动作 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 译文按 (章节, 流水线) 存储互不覆盖，前端只认「流水线」这一层：动作（预分析 / 提取术语）由流水线自己声明，术语表是流水线可选的能力，重译只对同流水线生效。

**Architecture:** 新表 `chapter_translations` 取代 `chapters` 上的四个译文列；`translate::contract` 成为唯一读写口（按流水线读写 / 清理 / 汇总）。`TranslationPipeline` 新增 `actions()` / `run_action()` / `glossary()`，`JobMode::Analyze` 与 `bootstrap_only` 删除，job 只保留通用状态 + 流水线自报的 `stage` 字符串。`glossary_entries` 表删除：bootstrap_qa 的预分析产物与 jsonl_window 的用户术语都落在各自的 `pipeline_states`。前端按流水线读目录 / 译文 / 进度，重译 = 清本流水线译文后整本重跑。

**Tech Stack:** Rust（Axum 0.8、Sea-ORM、sqlx 迁移、SQLite）、Vue 3 + TypeScript + Pinia、vitest。

**Spec:** 本计划直接来自 2026-12-15/16 与用户确认的模型（对话记录），无独立 spec 文件；`docs/database-design.md` 在 Task 7 同步更新。

## Global Constraints

- Rust 改动后门禁：`cd server && cargo test --workspace`（Task 1/2 期间 bench 尚未迁移，按各 Task 标注的子集门禁；bench 自身测试不要求通过，Task 4 只保证编译——用户决定）；前端门禁：`cd web && npm test && npm run build`。
- 不新增任何依赖；不碰 `C:/Users/Mier9/.zcode/worktrees/3c17/elabw-rs` 这个额外 worktree。
- 迁移只前进不回滚，必须能在「已有译文 + 已有 `analyze` job 行 + `bootstrap`/`translating` 状态 job 行」的旧库上一次跑通（dev 库 `server/runtime-data/app.db`）。
- 新迁移文件名固定为 `server/migrations/20261216000003_per_pipeline_translations.sql`。
- 默认流水线名常量沿用 `translate::pipeline::DEFAULT_PIPELINE_NAME`（= `bootstrap_qa`）。
- 所有 400/404 错误文案用机器可读前缀：`unknown_mode: {raw}`、`unknown_action: {key}`、`unknown_pipeline: {name}`、`glossary_not_supported: {name}`、`glossary_read_only: {name}`、`glossary_term_not_found: {id}`、`glossary_term_requires_source_and_target`。
- `apply_patch` 在本仓库会把被改文件 LF→CRLF、并可能吃掉缩进：每次 apply_patch 后运行 `git diff --stat` 确认只动了目标文件，并用 `sed -i 's/\r$//' <files>` 还原 LF。
- 验证用的后端 / vite 进程在验证结束后必须立即杀掉（用户曾因端口被占无法 `cargo start`）。
- 不实现 `agents.rs` 里三个 `todo!()` 的 Agent 骨架；不给 bootstrap_qa 做术语编辑（只读）。
- 提交时不要 `git add -A`：工作区里 `plan.txt`、`server/tmp.txt`、`server/todo.txt` 三个被删文件保持未暂存（用户未决定 `git rm` 还是 checkout）。

## Review Focus

1. 旧库升级：迁移只做结构变更，**不回填旧译文**（用户决定旧数据不要，`chapter_translations` 迁移后为空）；`mode='analyze'` 的 job → 动作键，`status` 为 `bootstrap`/`translating` 的 job 行 → `running` + 对应 `stage`，旧库启动不报错。（Task 1 `migration_normalizes_legacy_job_rows`）
2. 用流水线 B 开始翻译时 A 未译完 → A 的译文行 + A 的章节级中间态被清、A 的术语 / 预分析产物保留；A 已译完 → 一律不动。（Task 2 `translate_clears_only_incomplete_other_pipelines_and_keeps_assets`）
3. 一本书两条流水线都有译文：阅读器切换流水线后目录状态与正文都随之变化，阅读进度不丢。（Task 3 `translations_coexist_per_pipeline_and_reading_selects_pipeline`，Task 6 `switching_pipeline_reloads_toc_and_keeps_progress`）
4. 术语表写入边界：只读流水线 PUT/DELETE → 400 `glossary_read_only`；DELETE 不存在的 id → 404；PUT 空原文 → 400 且不写库。（Task 3 `glossary_write_boundaries`）
5. 同流水线重译：清掉自己的译文与进度、保留产物后整本重跑；对「从未译过」的书点重译也能正常跑。（Task 2 `retranslate_clears_only_own_pipeline`，Task 6 「重译」确认 → `mode=retranslate`）

---

## 文件结构

| 文件 | 职责 | Task |
| --- | --- | --- |
| `server/migrations/20261216000003_per_pipeline_translations.sql` | 建 `chapter_translations`（不回填）、job 列 `stage`、归一化旧 job 行、删旧列与 `glossary_entries` | 1 |
| `server/crates/common/src/entities/chapter_translations.rs` | 新实体 | 1 |
| `server/crates/common/src/entities/{chapters,translation_jobs,mod,series}.rs`、`constants/mod.rs` | 删字段 / 加 `stage` / 删 glossary 常量 / 加 `premium_job_stage` | 1 |
| `server/crates/common/tests/migration_legacy.rs` | 迁移对旧库的结构变更 + job 行归一化测试 | 1 |
| `server/crates/translate/src/contract.rs` | 按流水线读写译文、job stage | 2 |
| `server/crates/translate/src/pipeline.rs` | `PipelineAction` / `JobMode` / `GlossaryEditor` trait / registry | 2 |
| `server/crates/translate/src/worker.rs` | 模式分派、重译清理、切换流水线清理 | 2 |
| `server/crates/translate/src/pipelines/bootstrap_qa/{mod,orchestrator,context,bootstrap/mod}.rs` + 新 `product.rs` | 预分析产物入 pipeline_states、动作、只读术语 | 2 |
| `server/crates/translate/src/pipelines/jsonl_window/{mod,glossary/mod,state}.rs` | `stop_after_glossary`、用户术语入 pipeline_states、动作、GlossaryEditor | 2 |
| `server/crates/translate/src/test_support.rs` | 测试夹具 | 2 |
| `server/crates/api/src/{task_man,pipeline,reader,novel}/{handlers,models,routes}.rs`、`openapi.rs` | 接口 | 3 |
| `server/crates/api/tests/contract.rs`、`tests/contract/pipeline_ui.rs` | 接口契约测试 | 3 |
| `server/crates/bench/src/{main,config,case}.rs` | 只保证编译：读 `chapter_translations`、去 `glossary_entries`、`bootstrap_only` → `run_action("bootstrap")` | 4 |
| `web/src/{types.ts,api/*.ts,stores/*.ts,composables/useTaskDisplay.ts,composables/useTranslationStatus.ts}` | 前端数据层 | 5 |
| `web/src/components/{BookCard,GlossaryModal,TasksPanel,TocSidebar}.vue`、`pages/ReaderPage.vue` | 前端组件 | 6 |
| `docs/database-design.md`、`CLAUDE.md` | 文档 | 7 |

---

### Task 0: 基线确认

**Files:** 无改动

- [ ] **Step 1: 确认工作区状态**

Run: `git status --short && git log --oneline -3`
Expected: 只有已知的未提交改动（若有与本项目无关的改动，先问用户是提交还是 stash，不要混进本计划的提交）；三个 deleted 的 scratch 文件保持原样。

- [ ] **Step 2: 跑基线**

Run: `cd server && cargo test --workspace 2>&1 | tail -5 && cd ../web && npm test 2>&1 | tail -5`
Expected: 全绿。记下数字（Rust 测试数 / vitest 57）作为后续对照。

### Task 1: 迁移 + 实体 + 常量（common）

**Files:**
- Create: `server/migrations/20261216000003_per_pipeline_translations.sql`
- Create: `server/crates/common/src/entities/chapter_translations.rs`
- Create: `server/crates/common/tests/migration_legacy.rs`
- Modify: `server/crates/common/src/entities/chapters.rs`、`translation_jobs.rs`、`mod.rs`、`series.rs`、`server/crates/common/src/constants/mod.rs`
- Delete: `server/crates/common/src/entities/glossary_entries.rs`

**Interfaces:**
- Produces（后续所有 Task 依赖）:
  - 实体 `chapter_translations::Model { chapter_id: String, pipeline_name: String, translation_text: String, translation_doc_json: String, translation_status: String, translated_title: Option<String>, updated_at: <与 pipeline_states::Model.updated_at 同类型> }`，主键 `(chapter_id, pipeline_name)`，`auto_increment = false`，`belongs_to chapters`（on_delete Cascade）。
  - `chapters::Model` 删除 `translated_title / translation_text / translation_doc_json / translation_status`；`translation_jobs::Model` 新增 `stage: String`（列 `stage TEXT NOT NULL DEFAULT ''`）。
  - `constants::premium_job_status` 只剩 `QUEUED / RUNNING / DONE / CANCELLED / FAILED`；新增 `constants::premium_job_stage { BOOTSTRAP = "bootstrap", GLOSSARY = "glossary", TRANSLATING = "translating" }`；删除 `premium_job_mode::ANALYZE`、`chapter_status::SKIPPED` 及整个 `glossary_*` 常量模块（`glossary_scope_type / glossary_term_type / glossary_status / glossary_origin / glossary_default_priority`）。

- [ ] **Step 1: 写迁移测试（先失败）**

`server/crates/common/tests/migration_legacy.rs`：用 `sqlx::Sqlite` 内存库手工建旧 schema（只建 `chapters`、`translation_jobs`、`glossary_entries` 三张表，列按 20261216000002 之后的形态），插入：
  - 小说 n1 的故事章节 c1（text "A", doc `{"pipeline_name":"jsonl_window"}`, status `translated`）、c2（text "", doc "", status `no_translate`）。
  - n1 的 job：`mode='analyze' pipeline_name='bootstrap_qa'`；一条 `status='bootstrap'` 的 job；一条 `status='translating'` 的 job。

然后 `sqlx::raw_sql(include_str!("../../migrations/20261216000003_per_pipeline_translations.sql")).execute(&pool)`，断言：
```rust
fn test_migration_normalizes_legacy_job_rows()
// chapter_translations 存在且为空（不回填）；chapters 不再有 translation_text 等四列 (PRAGMA table_info)；glossary_entries 不存在 (sqlite_master)
// analyze job: mode == "bootstrap"; bootstrap/translating job: status == "running", stage 分别 "bootstrap" / "translating"; translation_jobs 有 stage 列
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cd server && cargo test -p common --test migration_legacy`
Expected: FAIL（迁移文件不存在 / include_str 报错）。

- [ ] **Step 3: 写迁移文件**

SQL 顺序固定（一段 SQL，一个文件）：
```sql
CREATE TABLE chapter_translations (chapter_id TEXT NOT NULL, pipeline_name TEXT NOT NULL, translation_text TEXT NOT NULL DEFAULT '', translation_doc_json TEXT NOT NULL DEFAULT '', translation_status TEXT NOT NULL DEFAULT 'no_translate', translated_title TEXT, updated_at INTEGER NOT NULL DEFAULT (unixepoch()), PRIMARY KEY (chapter_id, pipeline_name));
-- 不回填：旧译文随 chapters 四列一起丢弃（用户决定旧数据不要）；下面只把旧 job 行的 status / mode 归一化
ALTER TABLE translation_jobs ADD COLUMN stage TEXT NOT NULL DEFAULT '';
UPDATE translation_jobs SET stage = 'bootstrap' WHERE status = 'bootstrap';
UPDATE translation_jobs SET stage = 'translating' WHERE status = 'translating';
UPDATE translation_jobs SET status = 'running' WHERE status IN ('bootstrap', 'translating');
UPDATE translation_jobs SET mode = CASE pipeline_name WHEN 'jsonl_window' THEN 'glossary' ELSE 'bootstrap' END WHERE mode = 'analyze';
ALTER TABLE chapters DROP COLUMN translated_title; ... DROP COLUMN translation_text; ... DROP COLUMN translation_doc_json; ... DROP COLUMN translation_status;
DROP TABLE IF EXISTS glossary_entries;
```
先 `grep -n translation_ server/migrations/*.sql` 确认没有索引 / 触发器 / 视图引用这四列（有的话在 DROP 前先 DROP INDEX）。

- [ ] **Step 4: 写实体与常量**

按 Interfaces 块改 `chapter_translations.rs`（新建）、`chapters.rs`、`translation_jobs.rs`、`mod.rs`（注册新实体、删 `glossary_entries`）、`series.rs`（删 glossary 关系）、`constants/mod.rs`。`updated_at` 类型照抄 `pipeline_states.rs` 实体。

- [ ] **Step 5: 跑迁移测试 + common 单测**

Run: `cd server && cargo test -p common`
Expected: PASS（含新测试）。此时 `translate` / `api` / `bench` 编译失败是预期的，Task 2/3/4 修复。

- [ ] **Step 6: Commit**

```bash
git add server/migrations/20261216000003_per_pipeline_translations.sql server/crates/common
git commit -m "db: store translations per (chapter, pipeline), add job stage, drop glossary_entries"
```

### Task 2: translate crate —— 契约、流水线动作、术语能力、worker

**Files:**
- Modify: `server/crates/translate/src/contract.rs`、`pipeline.rs`、`worker.rs`、`test_support.rs`
- Modify: `server/crates/translate/src/pipelines/bootstrap_qa/mod.rs`、`orchestrator.rs`、`context.rs`、`bootstrap/mod.rs`
- Create: `server/crates/translate/src/pipelines/bootstrap_qa/product.rs`
- Modify: `server/crates/translate/src/pipelines/jsonl_window/mod.rs`、`glossary/mod.rs`、`state.rs`

**Interfaces:**
- Consumes: Task 1 的实体与常量。
- Produces（api / bench 直接使用）—— `translate::contract`：
```rust
pub struct PipelineChapterSummary { pub pipeline_name: String, pub chapter_total: i64, pub chapter_translated: i64, pub chapter_pending: i64 } // translated = 行状态 in (TRANSLATED, QA_FAILED)；pending = 故事章节数 - translated（>=0）
pub async fn load_chapter_translation(db: &DatabaseConnection, chapter_id: &str, pipeline_name: &str) -> AppResult<Option<chapter_translations::Model>>
pub async fn chapter_translation_statuses(db: &DatabaseConnection, novel_id: &str, pipeline_name: &str) -> AppResult<HashMap<String, String>> // chapter_id -> status，只含有行的章节
pub async fn pipeline_translation_summaries(db: &DatabaseConnection, novel_ids: &[String]) -> AppResult<HashMap<String, Vec<PipelineChapterSummary>>> // 按 pipeline_name 排序，只列有 >=1 行的流水线
pub async fn primary_pipeline(db: &DatabaseConnection, novel_id: &str) -> AppResult<String> // translated 行最多者；并列取 updated_at 最新；再并列取名字序；没有行 -> DEFAULT_PIPELINE_NAME
pub async fn persist_chapter_translation(db, chapter_id: &str, source_doc: &ChapterDocument, output: ChapterTranslationOutput, status: &str) -> AppResult<()> // 签名不变，改为 upsert 到 chapter_translations，键 (chapter_id, output.pipeline_name)
pub async fn set_chapter_translation_status(db, chapter_id: &str, pipeline_name: &str, status: &str) -> AppResult<()> // upsert 空文本行（NO_TRANSLATE / TRANSLATING 标记）
pub async fn load_pending_story_chapters(db, novel_id: &str, pipeline_name: &str) -> AppResult<Vec<chapters::Model>> // STORY 且该流水线没有 status=TRANSLATED 的行
pub async fn count_unsettled_story_chapters(db, novel_id: &str, pipeline_name: &str) -> AppResult<u64> // STORY 且没有 status in (TRANSLATED, QA_FAILED) 的行
pub async fn clear_chapter_translations(db, novel_id: &str, pipeline_name: &str) -> AppResult<u64>
pub async fn translated_pipelines(db, novel_id: &str) -> AppResult<Vec<(String, i64)>> // distinct pipeline_name + translated 行数
pub async fn report_job_stage(db, job_id: &str, stage: &str) -> AppResult<()> // 写 stage + updated_at，WHERE status NOT IN (CANCELLED, FAILED, DONE)
```
  删除：`set_job_status`、`clear_novel_translation`、`load_user_glossary_rows`。模块头注释（:1-35）改写为新契约。
- Produces —— `translate::pipeline`：
```rust
pub struct PipelineAction { pub key: &'static str, pub label: &'static str, pub description: &'static str }
pub enum JobMode { Translate, Retranslate, Action(String) } // as_str: "translate" | "retranslate" | <key>；parse(非 translate/retranslate 一律 Action(raw))；from_stored 同 parse
// is_satisfied_by(active): Translate 被 Translate|Retranslate 满足；Retranslate 只被 Retranslate；Action(k) 只被 Action(k)
pub struct PipelineRunOptions { pub retry_failed: bool, pub target_chapters: Option<Vec<String>>, pub params: serde_json::Value } // 删 bootstrap_only
pub struct GlossaryTerm { pub id: String, pub source: String, pub target: String, pub note: Option<String>, pub origin: String } // origin: "user" | "pipeline"；提取术语 id 为 ""
pub struct GlossaryTermInput { pub id: Option<String>, pub source: String, pub target: String, pub note: Option<String> }
#[async_trait] pub trait GlossaryEditor: Send + Sync { fn editable(&self) -> bool { true } ; async fn list(&self, db, novel_id: &str) -> AppResult<Vec<GlossaryTerm>>; async fn upsert(&self, db, novel_id: &str, input: GlossaryTermInput) -> AppResult<GlossaryTerm>; async fn delete(&self, db, novel_id: &str, term_id: &str) -> AppResult<()>; }
// TranslationPipeline 新增：fn actions(&self) -> Vec<PipelineAction> { vec![] }；async fn run_action(&self, ctx, key: &str) -> AppResult<()> { Err(BadRequest(format!("unknown_action: {key}"))) }；fn glossary(&self) -> Option<&dyn GlossaryEditor> { None }
// 删除 supports_analysis()、analysis_terms()、AnalysisTerm、free fn supports_analysis(name)。保留 clear_translation_state（默认 Ok）
// PipelineRegistry 新增：fn actions(&self, name) -> Vec<PipelineAction>（未注册 -> 空）；fn glossary_editor(&self, name) -> Option<&dyn GlossaryEditor>
```
- Produces —— worker：`pub async fn clear_for_retranslation(db, pipeline: &dyn TranslationPipeline, novel_id) -> AppResult<()>`（先 `pipeline.clear_translation_state` 再 `clear_chapter_translations(db, novel_id, pipeline.name())`）；`pub async fn clear_incomplete_other_pipelines(db, novel_id, keep: &str) -> AppResult<()>`（对 `translated_pipelines` 中每个 ≠ keep 的流水线：translated < `count_story_chapters(db, novel_id)` 则 `default_registry().get_if_registered(name)` 有就先 `clear_translation_state`，再 `clear_chapter_translations`，info 日志 `pipeline '{name}' incomplete on novel {id}: intermediate results cleared`）。

- [ ] **Step 1: 写 worker 测试（先失败）**

在 `worker.rs` 测试模块（夹具用 `test_support`，新增 `insert_translation(db, chapter_id, pipeline, text, status) -> chapter_translations::Model`）：
```rust
async fn retranslate_clears_only_own_pipeline() // 2 章；bootstrap_qa 在 ch1 translated，jsonl_window 在 ch1 translated；给 novel 存一行 jsonl glossary pipeline_states；clear_for_retranslation(bootstrap_qa) -> bootstrap_qa 0 行、jsonl 1 行、glossary state 仍在
async fn translate_clears_only_incomplete_other_pipelines_and_keeps_assets() // 3 章；A=bootstrap_qa 2/3 translated；B=jsonl_window 3/3 translated + glossary state；clear_incomplete_other_pipelines(keep=B) -> A 0 行、B 3 行、B glossary 仍在；再构造 keep=A 场景 -> B 完整不动
async fn job_mode_parse_and_satisfaction() // "bootstrap" -> Action("bootstrap")；Translate.is_satisfied_by(Retranslate) true；Action("x").is_satisfied_by(Translate) false
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cd server && cargo test -p translate worker`
Expected: 编译失败（函数不存在）。

- [ ] **Step 3: 实现 contract.rs / pipeline.rs / worker.rs / test_support.rs**

按 Interfaces 块。worker 细节：claim SQL 同时写 `stage = ''`；`run_claimed_job` 的分派 `match JobMode::from_stored(&job.mode)`：`Retranslate` → 未取消则 `clear_for_retranslation` 后 `pipeline.run`；`Translate` → 未取消则 `clear_incomplete_other_pipelines(db, novel_id, pipeline.name())` 后 `pipeline.run`；`Action(key)` → `pipeline.run_action(&ctx, &key)`；三路都包在现有 `catch_unwind` + 终态写入里；`ctx.options = PipelineRunOptions::default()`（删 `run_options_for`）；`recover_incomplete_jobs` 只查 `RUNNING`。`test_support::insert_chapter` 删掉三个 translation 字段。

- [ ] **Step 4: 让两条流水线编译并切换到新契约**

bootstrap_qa：
- 新建 `product.rs`：`pub const STATE_KEY_BOOTSTRAP: &str = "bootstrap";` `#[derive(Serialize, Deserialize, Default)] pub struct BootstrapProduct { pub source_language: String, pub style_notes: String, pub characters: Vec<CharacterEntry>, pub terminology: Vec<TerminologyEntry> }`（类型来自 `bootstrap/bootstrap_agent.rs` 的 `BootstrapAnalysis`）；`pub async fn load_product(db, novel_id) -> AppResult<Option<BootstrapProduct>>`、`pub async fn save_product(db, novel_id, &BootstrapProduct) -> AppResult<()>`（用 `jsonl_window/state.rs::save_novel_state` 同样的 `PipelineStateStore::put_json` 调用形态，novel 域）。
- `bootstrap/mod.rs::finish_bootstrap`：删 glossary_entries 写入，改 `save_product`（source_language / style_notes / characters / terminology）；`novels.source_language` 更新保留。
- `context.rs::build_book_prefix` 与 `orchestrator.rs:377-389`（glossary_terms、character_names）改读 `load_product`；prompt 文案不变。
- `orchestrator.rs::finalize_chapter_status`：有 section 走 `persist_chapter_translation`（`from_one_to_one(NAME, ...)`）；无 section 的两条分支改 `set_chapter_translation_status(db, chapter_id, NAME, NO_TRANSLATE | TRANSLATED)`；删直接写 chapters 列的 legacy 路径。
- `mod.rs::run`：拆成 `run_impl(ctx, translate: bool)`；`run(ctx)` = `run_impl(ctx, true)`；`set_job_status(BOOTSRAP/TRANSLATING)` 改 `report_job_stage(premium_job_stage::BOOTSTRAP / TRANSLATING)`；`bootstrap_only` 改为 `if !translate || cancelled { return Ok(()) }`；`ensure_story_chapter_sections` 只处理「STORY 且 bootstrap_qa 没有 TRANSLATED 行」的章节；`all_chapters_settled` 改用 `count_unsettled_story_chapters(db, novel_id, NAME) == 0`。
- 删 `analysis_terms`；新增 `actions()` = `[PipelineAction { key: "bootstrap", label: "预分析", description: "只跑全书预分析（文风 / 角色 / 术语），不翻译" }]`，`run_action(ctx, key)` 只接受 `"bootstrap"` → `run_impl(ctx, false)`；`glossary()` 返回只读 `BootstrapQaGlossary`（`editable() == false`；`list` = product.terminology → `GlossaryTerm { id: "", source, target, note: description, origin: "pipeline" }`；`upsert`/`delete` → `Err(BadRequest("glossary_read_only: bootstrap_qa"))`）。

jsonl_window：
- `mod.rs::execute` 增加参数 `stop_after_glossary: bool`（替换 `options.bootstrap_only`，:166 处 `if stop_after_glossary { return Ok(()) }`）；`set_job_status(BOOTSRAP)` → `report_job_stage(premium_job_stage::GLOSSARY)`，`set_job_status(TRANSLATING)` → `report_job_stage(TRANSLATING)`；:28 文档注释更新；`load_pending_story_chapters(db, novel_id, PIPELINE_NAME)`。
- `state.rs` 新增 `pub const STATE_KEY_GLOSSARY_USER: &str = "glossary_user";`
- `glossary/mod.rs`：`load_user_entries` 改读 `glossary_user` novel 域状态（`Vec<UserGlossaryEntry { id, src, dst, info }>`，serde default 空）；新增 `save_user_entries`；新增 `JsonlWindowGlossary` 实现 `GlossaryEditor`：`list` = 用户（origin "user"）+ `GlossaryState.entries`（origin "pipeline", id ""）；`upsert` 先 trim，source/target 任一为空 → `Err(BadRequest("glossary_term_requires_source_and_target"))`；`input.id` 命中用户条目 → 原地改；否则 `match_key()` 与某用户条目相同 → 替换该条并保留其 id；否则追加 `{ id: format!("gt_{}", uuid::Uuid::now_v7()), src, dst, info: note }`；`delete` 按 id 删，找不到 → `Err(NotFound(format!("glossary_term_not_found: {id}")))`。`merge_runtime` 不变。
- `actions()` = `[PipelineAction { key: "glossary", label: "提取术语", description: "只跑术语提取，不翻译" }]`，`run_action` 只接受 `"glossary"` → `execute(ctx, /*translate*/ false, /*glossary*/ true, /*stop_after_glossary*/ true)`。

- [ ] **Step 5: 迁移两条流水线现有测试 + 新增测试**

jsonl_window `mod.rs` 测试：`chapter_row(&self, id) -> chapters::Model`（:708）换成 `translation_row(&self, id) -> chapter_translations::Model`（缺行即 panic），所有 `.translation_doc_json / .translation_status` 断言改读它；`pipeline_name` 断言改读行的 `pipeline_name`（:884）；5 处 `bootstrap_only = true`（:1246、:1377-1420、:1461、:1825）改成直接调 `execute(.., true, true, true)`；`load_user_entries` 相关测试改为 `save_user_entries` 夹具。新增：`user_glossary_upsert_delete_roundtrip`、`upsert_replaces_same_source_entry_keeping_id`、`glossary_action_stops_before_translation`（stop_after_glossary → 0 行 chapter_translations，glossary state 已保存）。
bootstrap_qa 测试：`mod.rs` checkpoint 测试（:1098-1248）、`context.rs`、`orchestrator.rs` 测试里插 glossary_entries 的夹具改成 `save_product`；新增 `bootstrap_action_is_declared_and_unknown_action_is_rejected`、`bootstrap_glossary_is_read_only`。

- [ ] **Step 6: 跑 translate 全部测试**

Run: `cd server && cargo test -p translate 2>&1 | tail -5`
Expected: PASS（记录测试数；部分旧用例被改写，总数不必等于原 94 + 新增）。

- [ ] **Step 7: Commit**

```bash
git add server/crates/translate
git commit -m "translate: per-pipeline translation contract, pipeline actions, glossary capability"
```

### Task 3: 接口（api）

**Files:**
- Modify: `server/crates/api/src/task_man/handlers.rs`、`task_man/models.rs`、`pipeline/handlers.rs`、`pipeline/models.rs`、`pipeline/routes.rs`、`reader/handlers.rs`、`reader/models.rs`、`novel/handlers.rs`、`novel/models.rs`、`openapi.rs`
- Modify: `server/crates/api/tests/contract.rs`、`server/crates/api/tests/contract/pipeline_ui.rs`

**Interfaces:**
- Consumes: Task 2 的 `translate::contract` / `translate::pipeline`。
- Produces（前端 Task 5 依赖的 HTTP 形状）：
  - `GET /api/v1/pipelines` → `PipelineListResponse { active, items: Vec<PipelineItem { name, description, actions: Vec<PipelineAction { key, label, description }>, capabilities: PipelineCapabilities { glossary: bool, glossary_editable: bool }, slots, configured }> }`（删 `supports_analysis`）。
  - 删 `GET /novels/{novel_id}/glossary`；新增 `GET/PUT /api/v1/novels/{novel_id}/pipelines/{pipeline_name}/glossary`、`DELETE .../glossary/{term_id}`：GET → `GlossaryResponse { novel_id, pipeline, terms: Vec<GlossaryTerm { id, source, target, note, origin }>, editable: bool }`；PUT body `GlossaryTermInput` → `GlossaryTerm`；DELETE → `ApiResponse<()>`。流水线未注册 → 404 `unknown_pipeline: {name}`；注册但无 `glossary()` → 404 `glossary_not_supported: {name}`；`!editable` 时 PUT/DELETE → 400 `glossary_read_only: {name}`。小说归属校验沿用（404 `novel_not_found` / 403 `novel_not_owned`）。
  - `GET /novels/{novel_id}/toc?pipeline=` → `TocResponse { pipeline: String, items, total }`；`pipeline` 省略或空 → `contract::primary_pipeline`；`TocItem.translation_status` 来自 `chapter_translation_statuses`，无行 → `NO_TRANSLATE`。
  - `GET /translation/chapter/{chapter_id}?pipeline=` → `ChapterResponse { ..., pipeline_name: String, translation_text, translation_status }`（同样的解析规则；无行 → `""` / `NO_TRANSLATE`）。删 `translation_pipeline()`（解析 doc_json 的辅助）。
  - `POST /tasks` 的 `mode`：`JobMode::parse`；`Action(key)` 时 `key` 必须在该流水线 `actions()` 里，否则 400 `unknown_mode: {raw}`；删 `pipeline_has_no_analysis`；活动 job 只看 `QUEUED/RUNNING`；插入 `stage: ""`。`TaskDetail` / `TaskListItem` 新增 `stage: String`。
  - `GET /novels` 的 `NovelListItem` 与 `GET /novels/{id}` 的 `NovelDetail`：删 `chapter_translated / chapter_pending`，保留 `chapter_total`，新增 `translations: Vec<PipelineChapterSummary { pipeline_name, chapter_total, chapter_translated, chapter_pending }>`（api 自己的同名 struct + `From<translate::contract::PipelineChapterSummary>`，带 utoipa derive）。
  - `delete_novel`：删 `chapter_translations`（按 chapter id 列表）、删 glossary_entries 那一行移除；`upload` 插入章节不再写三个 translation 字段。

- [ ] **Step 1: 更新 / 新增契约测试（先失败）**

`tests/contract/pipeline_ui.rs`（`insert_job_row` 加 `stage` 参数；`insert_chapter_row` 删 translation 字段；新增 `insert_translation_row(db, chapter_id, pipeline, text, status)`）：
```rust
async fn translations_coexist_per_pipeline_and_reading_selects_pipeline() // 1 章；bootstrap_qa 行 text "A"，jsonl_window 行 text "B"；toc?pipeline=bootstrap_qa -> pipeline "bootstrap_qa" status translated；chapter?pipeline=jsonl_window -> text "B" pipeline_name "jsonl_window"；不带 pipeline -> toc.pipeline == primary（两者 translated 并列，按 updated_at 最新；插入行时显式指定 updated_at）
async fn novel_list_reports_per_pipeline_translations() // 2 章、bootstrap_qa 1 行 translated -> item.translations == [{bootstrap_qa, 2, 1, 1}]；无译文的小说 -> translations == []
async fn task_action_mode_is_validated_against_pipeline_actions() // bootstrap_qa + mode=glossary -> 400 unknown_mode: glossary；jsonl_window + mode=bootstrap -> 400 unknown_mode: bootstrap；bootstrap_qa + mode=bootstrap -> 200 且 job 行 mode == "bootstrap" stage == ""
async fn glossary_write_boundaries() // jsonl_window PUT 空原文 -> 400 glossary_term_requires_source_and_target 且 GET 无变化；PUT {source:"アリス",target:"爱丽丝"} -> 200 id 非空 origin user；DELETE 不存在 id -> 404 glossary_term_not_found；DELETE 该 id -> ok；bootstrap_qa GET -> editable false，PUT -> 400 glossary_read_only；未知流水线 -> 404 unknown_pipeline
```
改现有 4 个：`task_modes_are_validated_and_only_compatible_active_jobs_are_reused`（analyze 分支改成 action 键校验）、`task_list_and_detail_expose_mode_pipeline_and_reported_progress`（断言 `stage`）、`pipelines_are_listed_and_the_glossary_returns_pipeline_and_user_terms`（新路径 + actions/capabilities）、`novel_list_reports_chapter_progress_and_chapters_expose_status_and_pipeline`（`translations` 字段）。`contract.rs::openapi_contract_contains_all_frontend_endpoints` 的端点清单改为：`/pipelines`、`/novels/{novel_id}/pipelines/{pipeline_name}/glossary`、`/novels/{novel_id}/pipelines/{pipeline_name}/glossary/{term_id}`，去掉 `/novels/{novel_id}/glossary`。

- [ ] **Step 2: 跑测试确认失败**

Run: `cd server && cargo test -p api`
Expected: 编译失败。

- [ ] **Step 3: 实现 handlers / models / routes / openapi**

按 Interfaces 块逐文件改。`job_progress` 的 legacy（空 pipeline_name 数 section）分支保留。

- [ ] **Step 4: 跑 common + translate + api**

Run: `cd server && cargo test -p common -p translate -p api 2>&1 | tail -8`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add server/crates/api
git commit -m "api: pipeline actions, per-pipeline reading and glossary capability endpoints"
```

### Task 4: 评测（bench，只保证编译）

**Files:**
- Modify: `server/crates/bench/src/main.rs`、`config.rs`、`case.rs`

**Interfaces:**
- Consumes: Task 2 的 `translate::contract::load_chapter_translation`、`TranslationPipeline::run_action`。
- Produces: 无新语义。`BenchMode` / profiles 不改：`BootstrapOnly` 变体保留，内部改为 `pipeline.run_action(&ctx, "bootstrap")`。

- [ ] **Step 1: 实现编译修复（范围最小）**

- `main.rs`：删 `glossary_entries` 导入与 :956-:958 的 glossary 读取（`report.glossary` 先置空列表，留 `// TODO(bench): 接 GlossaryEditor`）；`build_report` 里每章先 `contract::load_chapter_translation(db, &ch.id, pipeline_name)`，`ch.translation_*` 改读该行（无行按空文本 / `NO_TRANSLATE`）；`reset_chapter_translations` / `import_epub` 改为删 / 插 `chapter_translations` 行，不再写 chapters 的四列；`PipelineRunOptions` 去掉 `bootstrap_only`，:387 的 `bootstrap_only` 分支改为 `run_action(&ctx, "bootstrap")`。
- 测试夹具（:1543-:1545、:1607、:1647-:1649、:1716、:1747-:1749 等）：只删被移除的字段 / `glossary_entries` 插入，让测试代码能编译；不新增、不改断言语义。
- `case.rs`：去掉 `glossary_entries` 引用。

- [ ] **Step 2: 跑编译 + 全量测试（排除 bench 运行）**

Run: `cd server && cargo build --workspace 2>&1 | tail -5 && cargo test --workspace --exclude bench 2>&1 | tail -8`
Expected: build PASS（含 bench）；common / translate / api 测试 PASS。bench 自身测试是否通过不在本计划范围（用户决定 m01948 第 9 条）。

- [ ] **Step 3: Commit**

```bash
git add server/crates/bench
git commit -m "bench: compile against per-pipeline translations (no behavior port yet)"
```

### Task 5: 前端数据层（types / api / stores / composables）

**Files:**
- Modify: `web/src/types.ts`、`web/src/api/pipelines.ts`、`web/src/api/reader.ts`、`web/src/stores/pipelines.ts`、`web/src/stores/tasks.ts`、`web/src/stores/reader.ts`、`web/src/composables/useTaskDisplay.ts`、`web/src/composables/useTranslationStatus.ts`
- Test: `web/tests/factories.ts`、`web/tests/tasks.test.ts`、`web/tests/translationStatus.test.ts`、`web/tests/reader.test.ts`

**Interfaces:**
- Produces（Task 6 组件依赖）：
  - `types.ts`：`NovelItem { ..., chapter_total, translations: PipelineChapterSummary[] }`、`PipelineChapterSummary { pipeline_name, chapter_total, chapter_translated, chapter_pending }`、`PipelineAction { key, label, description }`、`PipelineCapabilities { glossary, glossary_editable }`、`PipelineInfo { name, description, actions, capabilities, slots?, configured? }`、`GlossaryTerm { id, source, target, note: string | null, origin: 'user' | 'pipeline' }`、`Glossary { novel_id, pipeline, terms, editable }`、`TocResponse { pipeline, items, total }`、`ChapterTranslation.pipeline_name: string`、`TaskStatus = 'queued' | 'running' | 'done' | 'failed' | 'cancelled'`、`TaskMode = 'translate' | 'retranslate' | string`、`TaskDetail.stage: string`。
  - `api/pipelines.ts`：`list()`、`glossary(novelId, pipeline)`、`upsertGlossary(novelId, pipeline, body: GlossaryTermInput)`、`deleteGlossary(novelId, pipeline, termId)`；`api/reader.ts`：`getToc(novelId, pipeline?) => TocResponse`、`getChapterTranslation(chapterId, pipeline?)`。
  - `stores/pipelines.ts`：删 `supportsAnalysis`；新增 `actionsOf(name): PipelineAction[]`、`hasGlossary(name): boolean`、`glossaryEditable(name): boolean`；`selected(novelId, translatedBy?)` 语义不变。
  - `stores/tasks.ts`：`isActive(status) = status === 'queued' || status === 'running'`；`translatedBy` 只由 `mode === 'translate' || mode === 'retranslate'` 的 job 更新（动作 job 不算）。
  - `stores/reader.ts`：新增 `pipeline: string`、`switchPipeline(name)`、`loadToc(id, pipeline?)`；`reloadToc()` / `loadChapter(idx)` 都带 `pipeline`；`resume(id, title, pipeline?)`。
  - `useTaskDisplay.ts`：`STAGE_LABELS = { bootstrap: '预分析中', glossary: '提取术语中', translating: '翻译中' }`；`stageLabel(job) = status === 'running' ? STAGE_LABELS[stage] ?? '运行中' : STATUS_LABELS[status]`；`modeLabel(mode, pipeline?)` → 动作显示其 `label`，查不到显示原 key；删 `MODE_LABELS.analyze`、`STATUS_LABELS.bootstrap/translating`；`stageProgressText(job)`：`stage === 'bootstrap' && unit !== 'round'` 时返回 `''`（沿用现状），其余照旧。
  - `useTranslationStatus.ts`：`BookState = 'none' | 'queued' | 'running' | 'done' | 'partial' | 'failed' | 'cancelled'`；删 `analyzing / trained / isAnalysisPhase`；`deriveBookState(job, summary)` 的 `summary` 类型改成 `PipelineChapterSummary | undefined`；`badgeFor(state, job, summary)` 的 `running` 分支显示 `stageLabel(job)`；`failed` 文案统一 `翻译中断 · N 章`。

- [ ] **Step 1: 更新测试（先失败）**

`factories.ts`：`job()` 默认加 `stage: 'translating'`。`tasks.test.ts`：`isActive({status:'bootstrap'})` 改为 false 断言；`apply` 后 `translatedBy` 用例加一条「mode = bootstrap 的 job 不设置 translatedBy」。`translationStatus.test.ts`：删 `analyzing / trained / 预分析中 / 训练` 相关用例（约 4 条），新增 `running + stage glossary → badge 提取术语中`、`running + stage translating → 翻译中 N%`。`reader.test.ts` 新增：
```ts
it('switching_pipeline_reloads_toc_and_keeps_progress') // toc 两次 GET 的 pipeline 参数分别为旧 / 新；切换后 toc 来自新响应；currentIdx 不变
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cd web && npm test 2>&1 | tail -8`
Expected: 新用例 FAIL / 类型错误。

- [ ] **Step 3: 实现数据层**

按 Interfaces 块。此时 `BookCard.vue` 等组件会类型报错是预期的（Task 6 修）。

- [ ] **Step 4: 跑单测**

Run: `cd web && npx vitest run tests/tasks.test.ts tests/translationStatus.test.ts tests/reader.test.ts`
Expected: PASS。`BookCard` / `GlossaryModal` / `TasksPanel` / `ReaderPage` 此时仍引用已删除的 `supportsAnalysis` / `user_terms`，它们的测试与 `vue-tsc` 在本 Task 不跑，Task 6 修复；本 Task 的提交是中间态。

- [ ] **Step 5: Commit**

```bash
git add web/src web/tests
git commit -m "web: per-pipeline data layer, pipeline actions, stage display"
```

### Task 6: 前端组件

**Files:**
- Modify: `web/src/components/BookCard.vue`、`GlossaryModal.vue`、`TasksPanel.vue`、`TocSidebar.vue`、`web/src/pages/ReaderPage.vue`
- Test: `web/tests/bookCard.test.ts`、`web/tests/tasksPanel.test.ts`

**Interfaces:**
- Consumes: Task 5 全部。

- [ ] **Step 1: 重写组件测试（先失败）**

`bookCard.test.ts`（fixture `PIPELINES` 改为含 `actions: [{ key: 'bootstrap', label: '预分析', ... }]`、`capabilities: { glossary: true, glossary_editable: false }`；`novel()` 加 `translations: []`）：
```ts
it('渲染流水线声明的动作按钮，点击以动作键作为 mode 发起任务') // 「预分析」按钮 -> POST mode 'bootstrap'
it('动作按钮在未装载或忙时禁用')
it('所选流水线已有译文时显示「重译」，确认后以 mode=retranslate 发起') // 文案含「会保留」；POST mode 'retranslate'
it('动作列表为空时不渲染动作按钮')
it('只有 capabilities.glossary 为真才显示「术语表」') // true -> 发出 glossary 事件；false -> 无按钮
it('其他流水线的任务进行中时徽标显示该流水线且不显示进度条')
```
删除旧的「训练」「换「直译」重译」「只续译剩余章节」「translatedBy 推导」用例；保留状态徽标 / 进度条 / 流水线下拉 / 取消 / 阅读 / 删除 / 去设置 用例并把 fixture 字段对齐。`tasksPanel.test.ts`：术语表按钮条件改为 `hasGlossary(job.pipeline_name)`，与 job 状态无关。

- [ ] **Step 2: 跑测试确认失败**

Run: `cd web && npm test -- bookCard`
Expected: FAIL。

- [ ] **Step 3: 实现 BookCard.vue**

- `summaryFor(pipeline) = novel.translations.find(t => t.pipeline_name === pipeline) ?? { chapter_total: novel.chapter_total, chapter_translated: 0, chapter_pending: novel.chapter_total }`；徽标 / 进度条 / 阅读按钮都基于所选流水线的 summary。
- `job = tasks.jobOf(novel.id)`；`ownJob = job?.pipeline_name === pipeline ? job : undefined`；`active = job && isActive(job.status)`。
- 动作区：`v-for` `pipelines.actionsOf(pipeline)` 渲染按钮（文字 = `action.label`，`title` = `action.description`，`:disabled="busy || notConfigured"`，点击 `run(action.key)`）；删「训练」。
- 主按钮：`active` → 「取消任务」（取消的是 novel 上的 job）+ 「阅读」（所选流水线有译文）；否则 `summaryFor(pipeline).chapter_pending > 0` → `translatedChapters > 0 ? 继续翻译 : 开始翻译`（`run('translate')`），否则 「阅读」。
- 次要行：「重译」（`v-if="!active && summaryFor(pipeline).chapter_translated > 0"`，`disabled="busy || notConfigured"`）→ 确认框标题「重新翻译」，正文「将清空「X」在《Y》上的 N 章译文并整本重译；已提取的术语与预分析结果会保留。」，按钮「先不要」/「清空并重译」→ `run('retranslate')`；「术语表」（`v-if="hasGlossary(pipeline)"`）；删「只续译剩余章节」与 `needsRetranslate / showResume / canAnalyze`。
- 其他流水线任务进行中（`job && !ownJob && active`）：徽标文案 `${pipelineShort(job.pipeline_name)}任务进行中`，不显示进度条。

- [ ] **Step 4: 实现 GlossaryModal / TasksPanel / 阅读器**

- `GlossaryModal.vue`：下拉只列 `hasGlossary` 的流水线；单列表格 原文 / 译文 / 说明 / 来源（`origin === 'user'` → 「用户」，否则「提取」）；`editable` 时顶部表单（原文 / 译文 / 说明 / 「添加」→ `upsertGlossary`，失败 toast）且用户行有「删除」→ `deleteGlossary`；空态文案「还没有术语。」+ 有动作时追加「先在书卡上运行「${首个动作 label}」。」；脚注「术语 N 条 · 用户术语 M 条（翻译时优先于同原文的提取术语）」。删 `TERM_TYPE_LABELS`、`user_terms`。
- `TasksPanel.vue`：「术语表」按钮条件 `pipelines.hasGlossary(job.pipeline_name)`，文案「术语表」，`@click` emit `glossary(novel_id, pipeline_name)`；mode 标签用 `modeLabel(job.mode, job.pipeline_name)`。
- `ReaderPage.vue`：标题右侧 `<select v-if="(detail.translations.length ?? 0) > 1" :value="reader.pipeline" @change="onSwitchPipeline">`，选项来自 `detail.translations`；`onSwitchPipeline` → `reader.switchPipeline(name)`（实现：`pipeline = name` → `loadToc(novelId, name)` → `isReadable(currentIdx) ? currentIdx : nextReadableIdx(currentIdx) ?? currentIdx` → `loadChapter(idx)`，进度不重置）；`resume(novelId, title, pipelines.selected(novelId))`。`TocSidebar` 无需改（已按 `translation_status` 渲染）。

- [ ] **Step 5: 跑单测 + 构建**

Run: `cd web && npm test 2>&1 | tail -6 && npm run build 2>&1 | tail -3`
Expected: vitest PASS；`vue-tsc` + vite 构建成功。

- [ ] **Step 6: 真机冒烟（起服务后必须杀掉）**

Run: `cd server && ./target/debug/app.exe` 后台 + `cd web && npm run dev` 后台（用 `run_in_background`，记下 job id）。Playwright：登录 dev 用户（dev@example.com / dev123456）→ 书卡出现「预分析」按钮、有译文书卡出现「重译」→ 阅读页出现流水线下拉并切换 → 设置页正常。完成后 `job_kill` 两个 job，`netstat -ano | grep -E ':5173|:8080' | grep LISTEN` 为空。
Expected: 无 console error；端口已释放。

- [ ] **Step 7: Commit**

```bash
git add web/src web/tests
git commit -m "web: pipeline-declared actions, per-pipeline retranslate and reader pipeline switch"
```

### Task 7: 文档

**Files:**
- Modify: `docs/database-design.md`、`CLAUDE.md`

- [ ] **Step 1: database-design.md**

§1 原则：B 层去掉 `glossary_entries`、加 `chapter_translations`（「阅读器与 bench 唯一必读」移到这张表）；§3 ER 加 `chapter_translations`、删 `glossary_entries`、`chapters` 去四列；§4.7 `chapters` DDL 去四列；新增 §4.14 `chapter_translations` DDL（与迁移一致）；§4.8 `translation_jobs` 的 `mode` 改为 `translate | retranslate | <动作键>`、`status` 改为 `queued | running | done | cancelled | failed`、新增 `stage`（流水线自报：`bootstrap / glossary / translating`）；删 §4.9 `glossary_entries`；§4.10 `pipeline_states` 补一句「bootstrap_qa 的 `bootstrap` 产物与 jsonl_window 的 `glossary` / `glossary_user` 都在这里」；§5 矩阵：删 cascade 行里的 glossary_entries，bootstrap_qa 行改「写 chapter_sections + chapter_translations + pipeline_states(bootstrap)」，jsonl_window 行补 `glossary_user`；§6 迁移路径补 20261216000003 的说明（不回填，旧译文丢弃；job 行 status / mode 归一化）。

- [ ] **Step 2: CLAUDE.md**

`translation_jobs` 描述、任务管理一节的 `mode` 说明（删 analyze、补动作键）、Job 状态机补 `stage`、`translate/src/pipeline.rs` 一行补 `actions / run_action / glossary`、`pipeline/` 一行补新 glossary 路由、`reader/` 一行补 `?pipeline=`、前端 components 一行补阅读器流水线切换。

- [ ] **Step 3: 残留扫描 + 全量门禁**

Run: `grep -rn "glossary_entries\|supports_analysis\|bootstrap_only\|analysis_terms\|clear_novel_translation\|set_job_status" server/crates web/src docs/database-design.md CLAUDE.md; grep -rn "analyze" server/crates web/src | grep -v "analyze_" ; cd server && cargo test --workspace 2>&1 | tail -3 && cd ../web && npm test 2>&1 | tail -3`
Expected: grep 只剩 `server/migrations/` 历史文件（含新迁移里的 `'analyze'`）；测试全绿。

- [ ] **Step 4: Commit**

```bash
git add docs/database-design.md CLAUDE.md
git commit -m "docs: per-pipeline translations, pipeline actions and stage"
```

---

## 执行顺序与门禁汇总

| Task | 门禁 | 提交 |
| --- | --- | --- |
| 0 基线 | 现状全绿 | — |
| 1 迁移 + common | `cargo test -p common` | db |
| 2 translate | `cargo test -p translate` | translate |
| 3 api | `cargo test -p common -p translate -p api` | api |
| 4 bench（仅编译） | `cargo build --workspace` + `cargo test --workspace --exclude bench` | bench |
| 5 web 数据层 | vitest 数据层三个测试文件 | web（中间态） |
| 6 web 组件 | `npm test && npm run build` + 冒烟 | web |
| 7 文档 | grep + 全量 | docs |
