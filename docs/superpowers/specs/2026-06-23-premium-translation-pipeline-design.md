# Premium 翻译流水线设计（bootstrap 之后的正式翻译）

> 分支: `feat/trucate-continue`
> 目标: 实现 bootstrap 之后的正式翻译流水线 —— Orchestrator 逐章逐 segment 翻译，Translator→QA→Repair 中等流水线，segment 级翻译 + id 对齐结构化输出，译文存 `chapters.translation_text`。

## 背景与动机

- **bootstrap 已实现**：`BootStrapAgent::run_segment` 跑完，产出 `novels.bootstrap_data_json`（完整 `BootstrapState`：genre/tone/worldbuilding/style_notes/characters/terminology/...）+ `glossary_entries`（术语，`origin=bootstrap_agent`）。
- **翻译流程全是 todo! 骨架**：`PremiumPipeline::run` 只调 bootstrap 后直接返回（orchestrator 调用被注释）；`Orchestrator::run_chapter_loop`、`ContextBuilder::build_*`、`TranslatorAgent`/`QaAgent`/`RepairAgent`/`ReviewerAgent`/`GlossaryCuratorAgent` 全是 `todo!()`。
- **本设计**：把翻译骨架填实 —— 中等流水线（Translator→QA→Repair），segment 粒度翻译，复用 bootstrap 的 segment 构造 + LlmClient 的 response_format strict + 续写兜底。

## 已确认的核心决策

1. **Agent 流水线：中等** —— `Translator → QA → Repair`（QA 失败才 repair）。Reviewer/GlossaryCurator 暂不实现（YAGNI，后续按需）。
2. **QA：纯程序检查** —— 段落数对齐、id 命中、术语命中、引号配对、长度比例。无 LLM 调用，快/免费/确定。
3. **翻译粒度：segment** —— 多 section 合并到 `translation_segment_size`（默认 10000 字符），仿 bootstrap `get_segments`。
4. **拆回：id 对齐** —— translator 用 response_format strict 输出 `{sections:[{id, translation}]}`，per-section 对齐；但**不存 section 级**，按 section idx 拼接成整章。
5. **存储：只 chapter** —— 译文写 `chapters.translation_text`；`chapter_sections.translation_text` 字段保留但精翻**暂不写**（留后续 section 级功能）。
6. **并发：全串行** —— 章 idx 序 → segment 序，逐个翻译。section context 的「左邻已译」依赖串行才干净。
7. **复用** —— bootstrap 的 segment 构造逻辑 + `LlmClient::complete`（response_format strict 两阶段兜底 + 零 clone）。

## 非目标

- 不实现 ReviewerAgent / GlossaryCuratorAgent（章级审校 / 术语裁决，后续）。
- 不写 `chapter_sections.translation_text`（section 级译文存储，后续功能）。
- 不并发（串行 MVP；并发是后续数据驱动优化）。
- 不改库表结构（复用现有 `chapters.translation_text`/`translation_status` + `glossary_entries` + `bootstrap_data_json`）。
- 不动 fast mode（边看边翻）路径。

---

## §1 config：translation_segment_size

`LlmProviderConfig` 新增字段（与 `segment_size` 并列，后者是 bootstrap 用的输入分段大小；translation 的是翻译输出规模相关的分段）：

```rust
pub struct LlmProviderConfig {
    // ... 既有字段 ...
    pub segment_size: usize,                    // bootstrap 用（默认 20000）
    pub translation_segment_size: usize,        // 新增：翻译用（默认 10000）
}
```

TOML：`translation_segment_size = 10000`（缺省 10000）。语义：一章的 sections 累积 scalar 数逼近但不超过此值则归为一个翻译 segment。

## §2 数据流总览

```
PremiumPipeline::run(novel_id):
    self.bootstrap(novel_id).await?;                         // 已实现
    let orch = Orchestrator::new(self.db.clone(), self.llm_client.clone(), self.config.clone());
    orch.run_chapter_loop(novel_id).await?;                  // ← 本设计实现
    Ok(())

Orchestrator::run_chapter_loop(novel_id):
    for chapter in load_chapters_in_order(novel_id):         // 章 idx 序
        translate_chapter(chapter)                           // 串行
    // 全书完成

Orchestrator::translate_chapter(chapter):
    chapters.translation_status = 'translating'
    segments = split_into_segments(chapter.sections, translation_segment_size)  // §3
    let mut section_translations: Vec<(section_idx, String)> = vec![]
    for segment in segments:                                 // segment 序，串行
        let out = translator.run(segment, chapter, /*左邻已译*/).await?  // §4
        let qa_report = qa.check(segment, out).await?        // §5，纯程序
        let final_out = if qa_report.fail {
            repair.run(segment, out, qa_report).await?       // §6
        } else { out };
        section_translations.extend(final_out.per_section())  // 收集 (idx, 译文)
    chapter.translation_text = section_translations 按 idx 排序拼接
    chapters.translation_status = 'translated'
```

## §3 segment 构造（复用 bootstrap 逻辑）

bootstrap 的 `get_segments(chapter_id, segment_size)`（`premium/bootstrap/mod.rs`）已实现「累积 section scalar 到 segment_size 拆分」逻辑，产出 `Vec<ChapterSegment { section_ids, text }>`。

**提取为共用 helper**（从 `BootStrapAgent::get_segments` 抽出，或翻译内联复用同一逻辑）：

```rust
/// 把 sections 按 scalar 累积到 target_size 拆成多组。单个超限的 section 单独成组。
fn split_into_segments(sections: &[SectionRow], target_size: usize) -> Vec<Segment>
```

`Segment { section_ids: Vec<String>, section_idx: Vec<usize>, texts: Vec<String> }`（翻译需要 section_idx 做最终拼接排序，section_ids 做 id 对齐）。

> bootstrap 的 `ChapterSegment` 可复用或翻译定义自己的（多带 section_idx）。实现时定。

## §4 TranslatorAgent

### 输入（构造 LlmRequest）
- **system**（strict 精简）：翻译任务说明 + 输出格式（per-section，id 对齐）+ glossary 子集（book 级术语）+ bootstrap 提炼（genre/tone/style_notes/characters 摘要）。
- **history**（user）：segment 内多 section，带 id 标记 + 原文：
  ```
  Translate each section below. Keep section order and ids. Output per-section.

  [Section <id_1>]
  <原文_1>

  [Section <id_2>]
  <原文_2>
  ...
  ```
  + 左邻已译 section 的译文（作为上下文衔接，可选）。
- **schema**：`TranslationOutput`（response_format json_schema strict）。

### 输出结构（response_format strict）

```rust
#[derive(JsonSchema, Serialize, Deserialize)]
pub struct TranslationOutput {
    pub sections: Vec<TranslatedSection>,
}
#[derive(JsonSchema, Serialize, Deserialize)]
pub struct TranslatedSection {
    /// 对齐输入的 section id
    pub id: String,
    /// 该 section 的译文
    pub translation: String,
}
```

`schema = schemars::schema_for!(TranslationOutput)`，经 `LlmRequest { schema: Some(&schema), ... }` 进 Phase 1 strict（json_schema）。strict 截断则透明降级到 Phase 2 续写（复用 LlmClient 既有机制）。

> 复用 bootstrap 模式：BootStrapAgent 已验证的「schema 缓存 + strict/fallback 两套 prompt + LlmRequest」模式，translator 照搬。

### 返回
translator 解析 `TranslationOutput`，返回 `Vec<(section_idx, id, translation)>`（id 用于 QA，section_idx 用于最终拼接排序）。

### agent 依赖
- `TranslatorAgent` / `RepairAgent`：需 `Arc<LlmClient>`（调 `complete`）+ `Arc<Config>`（读 translation_target_language 等）。**构造时由 Orchestrator 注入**（Orchestrator 持有 llm_client + config，new agent 时 clone Arc 传入）。
- `QaAgent`：纯程序检查，**无需 llm_client**。
- `TranslationAgent` trait 的 `run(&self, ctx: &AgentContext)` 保持不变；agent 把 llm_client/config 作为 struct 字段持有（非 ctx）。

## §5 QaAgent（纯程序检查）

输入：segment（sections 原文 + ids）+ translator 输出（TranslationOutput）。产出 `QaReport { passed: bool, issues: Vec<QaIssue> }`。

检查项（全程序，无 LLM）：

| 检查 | 怎么做 | 失败示例 |
|------|--------|---------|
| **id 齐全** | 输出 id 集合 == 输入 section_ids 集合 | 漏译某 section / 多译 |
| **段落对应**（可选） | 每 section 译文段落数与原文比例合理（如 0.5x-2x） | 译文整段缺失 |
| **术语命中** | glossary_entries 的 source_term 在原文出现时，对应 target_term 应在译文中 | 术语未译/不一致 |
| **引号配对** | 译文「」""（）等成对 | 残缺引号 |
| **长度比例** | 译文总长 / 原文总长 在合理区间（如 0.3-3.0） | 整体过短（漏译）/过长（发散）|

任一失败 → `passed=false`，issues 附原因。

## §6 RepairAgent

输入：segment + QA 失败的 TranslationOutput + QaReport（issues）。流程：
- 把 issues 拼进 user message（如「上次输出漏了 section s3；术语 '小鳩' 应译为 '小鸠' 但缺失」），重新调 translator（同 schema，strict）。
- 返回新的 TranslationOutput。
- 可限制 repair 轮次（如最多 2 轮），仍失败则该 segment 标记失败、章 `translation_status='qa_failed'`，跳过（不阻塞全书）。

## §7 ContextBuilder（实现 build_*）

- **build_book_prefix(novel_id)**：读 `novels.bootstrap_data_json`（BootstrapState：genre/tone/narration/worldbuilding/style_notes/characters 摘要）+ `glossary_entries`（scope=novel, status=approved/frozen）。拼成稳定前缀（KV cache 友好）。
- **build_chapter_prefix(chapter_id)**：读 `chapters.summary`（bootstrap 产出的章摘要，可空）。
- **section context**：左邻 section 已译译文（衔接）+ 当前 segment 原文。串行保证左邻已就绪。

> 这些是 translator system prompt / user message 的素材来源。translator 用 LlmRequest 传递。

## §8 存储与状态

- `chapters.translation_text`：章译文（segment 的 section 译文按 idx 拼接）。精翻写。
- `chapters.translation_status` 状态机：`no_translate`（默认）→ `translating`（章开始）→ `translated`（章完成）/ `qa_failed`（repair 耗尽）。
- `chapter_sections.translation_text`：**精翻不写**（字段保留）。
- `glossary_entries`：只读（注入 prompt），精翻不写。

**无库表改动**。

## §9 并发：全串行

章 idx 序 → segment 序，逐个翻译。LlmClient 的 limiter 在串行下单调用不触发限流（留着无害）。串行保证 section context「左邻已译」依赖清晰。并发（segment/chapter 级）是后续数据驱动优化。

## 文件改动清单

| 文件 | 操作 | 说明 |
|------|------|------|
| `config.rs` | 修改 | `LlmProviderConfig` 加 `translation_segment_size`（默认 10000）+ `RawProviderConfig`/反序列化 |
| `premium/mod.rs` | 修改 | `PremiumPipeline::run` 接入 orchestrator（取消注释，传 llm_client+config） |
| `premium/orchestrator.rs` | 修改 | 实现 `run_chapter_loop` + `translate_chapter`；segment 循环 + translator/qa/repair 编排 |
| `premium/context.rs` | 修改 | 实现 `build_book_prefix` / `build_chapter_prefix`（读 bootstrap_data_json + glossary） |
| `premium/agents.rs` | 修改 | 实现 `TranslatorAgent` / `QaAgent` / `RepairAgent` 的 `run`；新增 `TranslationOutput` schema struct |
| `premium/segment.rs`（新增）或复用 bootstrap | 新增/修改 | `split_into_segments` 共用 helper（提取自 bootstrap get_segments） |
| `premium/bootstrap/mod.rs` | 修改（可选） | `get_segments` 提取共用，或翻译内联复制逻辑 |

**不涉及**：`openai_chat.rs`/`llm_client.rs`/`providers/mod.rs`（LlmClient 基础设施已就绪，复用）、fast mode（service/jobs）、前端。

## 测试策略

- **程序 QA 可单测**：构造 segment + TranslationOutput（正常/漏 id/术语缺失/引号残），断言 QaReport。
- **segment 构造**：`split_into_segments` 单测（累积到 target_size、单个超限单独成组）。
- **translator/orchestrator**：需 LLM（端到端手动：真实 doubao，bootstrap 后跑一章翻译，观察 segment 翻译 + strict 输出 + 章译文拼接 + status 流转）。

## 不在范围内（未来扩展）

- **ReviewerAgent**：章级一致性审校（人称/称谓/口吻）。
- **GlossaryCuratorAgent**：章内新术语提案 → `glossary_proposals`。
- **section 级存储**：`chapter_sections.translation_text`（section 级功能，如逐段显示/重译）。
- **并发**：segment/chapter 级并发（数据驱动优化）。
- **LLM QA**：程序 QA 抓不到的语义级问题（漏译/语气），后续按需。
