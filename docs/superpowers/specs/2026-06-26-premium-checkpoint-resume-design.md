# Premium Pipeline 断点重启与失败自愈设计

> 日期：2026-06-26
> 分支：`feature/stream-chat`（基于当前一长串 premium 改造继续）
> 状态：设计中

## 1. 背景与痛点

Premium pipeline（`bootstrap → 翻译`）当前不支持从失败进度重启：

- **bootstrap 完成后无法识别**：`finish_bootstrap` 把 `translation_jobs.status` 从 `bootstrap` 改成 `running`；而 `init_checkpoint` 只认 `status=bootstrap` 的 job。重启时查不到 → 新建 job → **从头重跑 bootstrap**。
- **glossary 非幂等**：`finish_bootstrap` 用 `INSERT` 写 glossary，bootstrap 重跑会让文风/角色条目**翻倍**。
- **翻译阶段零续传**：
  - `run_chapter_loop` 不检查 `chapters.translation_status`，不跳过已翻译章节；
  - `translate_chapter` 无 segment 级 checkpoint，章节内 in-memory 累积，**章节末才一次性 `commit_chapter`**，中断 = 整章重翻；
  - `chapter_sections.translation_status` 恒为 `no_translate`（从不更新）。
- **段失败即整章失败**：单段 `translate` 返回 Err → `chapter_failed=true; break` → 整章放弃，后续段不跑。

实际后果：长流程（一本书几十到上百次 LLM 调用）偶发抖动/段失败就丢整章，重启 = 全部重跑。

## 2. 目标与非目标

### 目标
1. **手动续跑**：`int_run(novel_id)` 从上次进度继续，不重跑已完成部分。
2. **核心逻辑可复用**：续跑逻辑设计为独立单元，将来自动扫描/崩溃自愈只是加一层入口。
3. **segment 级落库**：每段翻译完成立即写 `chapter_sections`，省 LLM 重算、段失败不丢整章。
4. **bootstrap 幂等**：重跑 bootstrap 不翻倍 glossary。

### 非目标（明确排除）
- **自动扫描/崩溃自愈入口**：本 spec 只做手动续跑，但 `resume` 核心为此预留。
- **glossary 唯一键 + slot 语义清理**：独立 spec。本 spec 用"先删后插"解决幂等。
- **premium 接入主流程 worker**（CLAUDE.md 的 TODO）：本 spec 仍是 example 直跑模式，但 `resume` 为接入预留。

## 3. 总体方案

**进度 = 数据状态**。不把翻译进度冗余进 `checkpoint_json`：

- **bootstrap 进度**：继续用 `checkpoint_json` 存 `CheckpointState`（已存在，含 `current_chapter_id` / `last_completed_section_id` / `analysis`）。
- **翻译进度**：直接用 `chapter_sections.translation_status`（`no_translate / translating / translated / failed`）驱动。每段翻译完成即落库，重启时扫表决定续跑点。
- **job status**：标识整体阶段（`bootstrap / translating / done`），不存段级进度。

## 4. 详细设计

### 4.1 三层状态机

**`translation_jobs.status`（premium job 整体阶段）**

| status | 含义 | resume 行为 |
|--------|------|------------|
| `bootstrap` | bootstrap 进行中 | 读 checkpoint 续 bootstrap |
| `translating` | 翻译进行中 | 扫 chapter_sections 续翻译 |
| `done` | 全部完成 | 跳过 |

> 修当前 `running` 歧义：`finish_bootstrap` 改设 `status = translating`（而非 `running`）。

**`chapter_sections.translation_status`（segment 级进度）**

| status | 含义 |
|--------|------|
| `no_translate` | 未翻译（稳态）|
| `translating` | 段进行中（瞬时态，resume 时与 `no_translate` 等价处理）|
| `translated` | 段完成，译文已落 `translation_text`（稳态）|
| `failed` | 段彻底失败（稳态，resume 策略决定重试或跳过）|

> 关键不变量：`translating` 只存在于运行中。resume 查询 `status IN (no_translate, translating)` 视为待翻译；翻译完成用 `translated/failed` 覆盖，`translating` 自然消失。无需 reset 步骤。

**`chapters.translation_status`（章级汇总）**

| status | 含义 |
|--------|------|
| `no_translate` | 未开始 |
| `translating` | 进行中 |
| `translated` | 全章 section 均 `translated` |
| `qa_failed` | 存在 `failed` section（已成功 section 保留）|

### 4.2 `PremiumPipeline::resume` —— 复用核心

```rust
pub struct ResumeOptions {
    /// true: 入口层先把 failed section 重置为 no_translate 再续跑（重试失败段）
    /// false: 把 failed 当作已处理跳过
    pub retry_failed: bool,
}

impl PremiumPipeline {
    pub async fn resume(&self, novel_id: &str, options: &ResumeOptions) -> AppResult<()> {
        // 1. 入口层 failed 策略（reset 后这些 section 会被 resume_translation 当待翻译处理）
        if options.retry_failed {
            self.reset_failed_sections(novel_id).await?;  // UPDATE ... status=no_translate WHERE status=failed
        }

        // 2. 决定是否需要跑 bootstrap（job 不存在 或 还在 bootstrap 阶段）
        let job_status = self.find_premium_job(novel_id).await?.map(|j| j.status);
        let needs_bootstrap = matches!(job_status.as_deref(), None | Some("bootstrap"));
        if needs_bootstrap {
            let job = self.get_or_create_job(novel_id).await?;  // None 时建 status=bootstrap
            self.do_bootstrap(&job).await?;                      // 完成时 status→translating
        }

        // 3. 翻译续跑（幂等：跳过已 translated，处理未完成 / failed-reset 的段）
        //    即使 job=done 也跑——全 translated 时自然全跳过；有 reset 的 failed 段则重试
        self.resume_translation(novel_id).await?;

        // 4. 全部章节 settled（无 no_translate/translating）时标 done
        if self.all_chapters_settled(novel_id).await? {
            self.mark_job_done(novel_id).await?;
        }
        Ok(())
    }
}
```

**关键设计**：`resume` 不是"按 job status 跳过"，而是"按需跑 bootstrap + 总是跑幂等的 `resume_translation`"。
- `job=done` 重启：不跑 bootstrap → `resume_translation` 全跳过 → mark_done。无害。
- `int_run(retry_failed=true)` + 有 failed 段：reset failed → `resume_translation` 重试那些段 → mark_done。✅ 解决了"job=done 想重试 failed"的矛盾。

> `resume` 是唯一的续跑核心。`int_run` 和未来的自动扫描都只是"决定调哪些 novel、传什么 options"。
>
> `mark_job_done` 条件：所有章节 `translation_status IN (translated, qa_failed)`（即无 `no_translate/translating`）。有 `qa_failed` 章也算 pipeline 跑完（段级失败已落库，是否重试由下次 `retry_failed` 决定）。

### 4.3 翻译续跑 `Orchestrator::resume_chapter_loop`

```
对每章（按 chapter_idx 升序）:
  若 chapter.translation_status == translated → 跳过
  否则:
    set chapter.translation_status = translating
    1. 加载该章 sections，过滤 status IN (no_translate, translating) 的（已 translated/failed 跳过）
    2. 若全部已 translated/failed → 汇总章状态，continue
    3. group_by_scalar 对"待翻译 sections"重新划分 segment（复用 premium::segment::group_by_scalar）
    4. 第一段的 left_context：取前一个 translated section 的 translation_text（从 DB 读，保证段间衔接）
    5. 逐段 translate:
         Ok(out) → 对 out.sections 每个 section：UPDATE chapter_sections
                   SET translation_text=?, translation_status='translated' WHERE id=?
         Err(e)  → 该段 sections UPDATE translation_status='failed'；WARN 日志；继续下一段（不阻塞）
    6. 章末汇总:
         全 translated            → chapter.translation_status = translated
         含 failed                → chapter.translation_status = qa_failed
    7. chapters.translation_text：从该章全部 sections 的 translation_text 按 section_idx 拼接重写
       （保持 reader 读取兼容；failed 段留空或占位）
```

**段级落库是核心变化**：当前 `translate_chapter` in-memory 累积、章末 `commit_chapter` 整章写；改为每段完成立即 UPDATE 对应 `chapter_sections`。即使章没跑完，已成功段译文已在 DB 不丢。

### 4.4 bootstrap 幂等修法

**`finish_bootstrap`（bootstrap/mod.rs）改动**：

1. status：`bootstrap → translating`（修当前 `→ running` 的歧义）。
2. glossary 幂等：
   ```rust
   // 先清旧（同 novel + bootstrap 产出），再插 —— 幂等
   OrmGlossaryEntry::delete_many()
       .filter(Column::ScopeType.eq(NOVEL))
       .filter(Column::ScopeId.eq(novel_id))
       .filter(Column::Origin.eq(BOOTSTRAP_AGENT))
       .exec(&self.db).await?;
   // 随后 insert 文风 / 角色 / 术语 glossary（现有逻辑）
   ```
   - bootstrap 重跑（崩溃恢复）不翻倍。
   - 非原子风险（删插间崩溃）可接受：崩溃后重跑会再清一次再插。

**`do_bootstrap` 改动**：接收 `job` 参数（由 `resume` 传入），不再内部调 `init_checkpoint` 查/建 job。`init_checkpoint` 删除（职责上移到 `resume` 的分流）。

### 4.5 入口统一

```rust
// examples/premium.rs
async fn clear_run() -> Result<()> {
    let (config, llm_client) = init_dep_mid()?;
    let db = init_db(true).await?;                       // 清库
    let novel_id = import_epub(&db, epub_path).await?;
    let pipeline = PremiumPipeline::new(db, Arc::new(config), Arc::new(llm_client));
    pipeline.resume(&novel_id, &ResumeOptions { retry_failed: false }).await?;  // 从头
    Ok(())
}

async fn int_run(novel_id: &str) -> Result<()> {
    let (config, llm_client) = init_dep_mid()?;
    let db = init_db(false).await?;                      // 不清库
    let pipeline = PremiumPipeline::new(db, Arc::new(config), Arc::new(llm_client));
    pipeline.resume(novel_id, &ResumeOptions { retry_failed: true }).await?;     // 续跑+重试失败段
    Ok(())
}
```

### 4.6 错误处理分层（与现有 retry 的关系）

| 层 | 兜底 | 已实现 |
|----|------|--------|
| `LlmClient::complete` 内 network retry | 瞬时抖动（Network/5xx/429）| ✅ `execute_with_retry` 已下沉 |
| `TranslatorAgent::translate` 内 parse retry | JSON 格式错（未转义引号等）| ✅ 已加 |
| 段级 `failed` 状态 | 上述都救不了的段 | 本 spec：落 `failed`，入口层策略重试 |

> 段 `failed` 不再 `bail` 整章，而是落库后继续后续段。

## 5. 数据模型与常量变更

### Schema
- **无 migration**：`chapter_sections.translation_status` / `chapters.translation_status` / `translation_jobs.status` 均为 TEXT，新状态值直接用。
- **无新表、无新列**。

### 常量（`contants`）
- `chapter_section_status` 补齐：`NO_TRANSLATE`（已有）、`TRANSLATING`、`TRANSLATED`、`FAILED`。
- `premium_job_status`：`BOOTSTRAP`、`TRANSLATING`、`DONE`（移除/弃用 `RUNNING`）。
- `chapter_status`：复用现有 `TRANSLATING` / `TRANSLATED` / `QA_FAILED`。

## 6. 涉及文件

| 文件 | 改动 |
|------|------|
| `contants.rs`（或 `contants/`）| 补 `chapter_section_status` 常量；`premium_job_status` 调整 |
| `premium/mod.rs` | 新增 `PremiumPipeline::resume` + `ResumeOptions` + `reset_failed_sections` + `find/create_premium_job` + `mark_job_done` |
| `premium/orchestrator.rs` | `run_chapter_loop` → `resume_chapter_loop`（加跳过/过滤/段级落库/失败续翻）；`translate_chapter` 段级落库 |
| `premium/bootstrap/mod.rs` | `do_bootstrap` 接收 job 参数；`finish_bootstrap` status→translating + glossary 先删后插；删 `init_checkpoint`（上移到 resume）|
| `premium/bootstrap/bootstrap_agent.rs` | `CheckpointState` 不变 |
| `examples/premium.rs` | `clear_run` / `int_run` 改调 `resume` |

## 7. 测试策略（纯逻辑，无 LLM）

| 测试 | 验证点 |
|------|--------|
| `resume_chapter_loop` 跳过已 translated 章 | chapter 状态过滤 |
| section 状态过滤 + 重划分 segment | 部分 translated 时只翻未完成 + segment 重组正确 |
| `translating` 视为待翻译 | 纳入重翻，翻译后覆盖 |
| 段失败 → `failed` + 续翻后续段 | 不阻塞 + 章末 qa_failed |
| `finish_bootstrap` 幂等 | 调两次，glossary 条数不翻倍 |
| `resume` 分流 | job 三态（None/bootstrap/translating/done）进对应阶段 |
| `reset_failed_sections` | failed→no_translate 重置 |

> 这些测试 mock DB 状态（sea-orm in-memory sqlite 或测试 fixture），不调 LLM。`Orchestrator` 的 section 过滤/重划分/汇总、`finish_bootstrap` 幂等、`resume` 分流都是纯数据逻辑。

## 8. 未来扩展（本 spec 预留，不实现）

```rust
// 自动扫描入口（崩溃自愈）—— 复用 resume 核心
async fn auto_scan_and_resume(pipeline: &PremiumPipeline) {
    for job in find_premium_jobs_by_status(&["bootstrap", "translating"]).await? {
        pipeline.resume(&job.novel_id, &ResumeOptions::default()).await.ok();
    }
}
```

- glossary 唯一键 + slot 语义清理：独立 spec。
