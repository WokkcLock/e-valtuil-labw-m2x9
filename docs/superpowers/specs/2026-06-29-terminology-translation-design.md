# Terminology 译名生效设计

- 日期：2026-06-29
- 分支：`feat/premium-only`
- 范围：后端 `server/`（前端交互式术语标注为后续独立工作，不在本次范围）

## 1. 背景与问题

premium 精翻产物中，大量专有名词（店名、杂志名、甜点名等）以**日文片假名原文**残留，未被译成中文。例如全文出现 44 次的 `タバスコ`、20 次的 `コギ`、12 次的 `パティスリー・コギ・アネックス・ルリコ`。

数据库体检结论：状态机正常（4 章 / 137 sections 全部 `translated`），问题出在**写入的译文内容**——专有名词未译。

## 2. 根因（三重叠加）

1. **落库断层**：`bootstrap/mod.rs::persist_bootstrap_result` 只把「文风」和「角色」写入 `glossary_entries`（共 2 条），**完全遗漏 `analysis.terminology`**（27 条）。术语只序列化进 `translation_jobs.checkpoint_json`，从不落库。

2. **结构断层**：`bootstrap_agent.rs::TerminologyEntry` 只有 `term`（原文）+ `category` + `description`（解释），**没有目标语言译名字段**；schema 注释还写着 `do NOT translate`。bootstrap 阶段根本不产出译名。

3. **上下文断层**：`context.rs::build_book_prefix` 只从 `glossary_entries` 渲染全书前缀；translator（`agents.rs::TranslatorAgent`）的 system prompt 只注入 `book_prefix`，且无「强制使用术语译名」的指令。此外 bootstrap 产出的 `style_notes` 文风提示里 LLM 自行写了「专有名词全部以片假名转写形式保留」，被原样注入 translator，形成反向指令。

补充：`agents.rs::QaAgent::check` 只检查 `IdMismatch` + `LengthRatio`；`QaIssueKind::TermMissing` 已定义但**从未被产出**，术语命中检查是空壳，无一致性兜底。

## 3. 目标与非目标

### 目标
- bootstrap 阶段为每个 terminology 条目产出中文译名（`target_term`）。
- 译名落库 `glossary_entries`，注入 translator 上下文并被强制使用。
- QA 程序兜底：译文残留原文 term 时触发 repair。
- 修正现有文风 glossary 条目 `term_type=person` 的错误。

### 非目标（YAGNI，明确排除）
- 前端交互式术语 tooltip（保留原文 + 点击看解释）。本次产出纯中文译文；但 glossary 三件套（原文/译名/解释）全部落库，为未来前端交互预留数据。
- 术语在译文中的位置标注 / 对齐结构。
- 存量 4 章数据重译（用户将重新上传重译，本次只改代码逻辑）。
- 用户可编辑术语表 UI。
- 章级 ReviewerAgent / GlossaryCuratorAgent（仍保持 `todo!()` 骨架）。

## 4. 设计

### 4.1 数据模型变更

`bootstrap_agent.rs::TerminologyEntry` 增加 `target_term` 字段：

```rust
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TerminologyEntry {
    /// 原文专有名词（保留原文，不翻译）。
    pub term: String,
    /// 该术语在 target_lang 下的标准译名。优先官方/通用中文译名，否则音译或意译。
    pub target_term: String,
    /// 分类：location | artifact | ability | organization | concept | title | other
    pub category: String,
    /// 基于原文证据的简短解释，用 target_lang 写。
    pub description: String,
}
```

- `target_term` 为**必填**（无 `#[serde(default)]`）。反序列化严格模式下，LLM 若漏给 `target_term` 立即触发 bootstrap 的 retry 循环（与现有 `BootstrapState` 严格反序列化策略一致）。
- `term` 注释仍保留「保留原文」，因其用作 glossary 的 `source_term`（原文 key）。

### 4.2 bootstrap prompt 强化

`bootstrap_agent.rs` 两处 system prompt（`build_system_prompt_strict` / `build_system_prompt_fallback`）的 `# Rules` 段追加两条：

1. **产出译名**：`For every terminology entry, provide target_term: a translation of the term into target_language. Prefer official/common Chinese translations; otherwise transliterate or translate by meaning. Never leave the original form (e.g. katakana) as the target_term.`
2. **约束 style_notes**：`style_notes describes tone/register/narrative voice ONLY. It MUST NOT contain translation directives such as "keep original", "preserve katakana", or retention strategy.`

### 4.3 terminology 落库（修复落库断层）

`bootstrap/mod.rs::persist_bootstrap_result` 在现有「文风」「角色」两条之后增加第 5 步：遍历 `analysis.terminology`，每条写一行 `glossary_entries`：

| glossary 字段 | 取值 |
|---|---|
| `scope_type` | `glossary_scope_type::NOVEL` |
| `scope_id` | `novel_id` |
| `source_term` | `entry.term`（原文） |
| `target_term` | `entry.target_term`（中文译名） |
| `term_type` | 按 `entry.category` 映射（见 4.4） |
| `description` | `entry.description` |
| `status` | `glossary_status::FROZEN` |
| `origin` | `glossary_origin::BOOTSTRAP_AGENT` |
| `priority` | `glossary_default_priority::BOOTSTRAP_AGENT` |

幂等性已由现有「先删该 novel 下 `origin=bootstrap_agent` 旧条目」保证（terminology 走相同 origin，重跑 bootstrap 自动清理旧术语，不翻倍）。

### 4.4 category → term_type 映射

`glossary_term_type` 现有值：`PERSON / PLACE / TERM / STYLE / ALIAS`。

| bootstrap `category` | glossary `term_type` |
|---|---|
| `location` | `PLACE` |
| `organization` / `concept` / `artifact` / `ability` / `title` / `other` | `TERM` |
| 未知 / 缺失 | `TERM`（兜底） |

person 不会出现（角色走 `characters`，已单独落库为 PERSON 条目）。映射逻辑封装为 `bootstrap/mod.rs` 内的私有 helper（如 `fn category_to_term_type(category: &str) -> &str`），便于单测。

### 4.5 文风条目 term_type 修正（修现有 bug）

`persist_bootstrap_result` 现有代码把「文风」和「角色」两条都硬编码为 `term_type = glossary_term_type::PERSON`。修正：

- **文风条目**（`style_model`）：改为 `glossary_term_type::STYLE`（`STYLE` 常量已存在，本就是为文风准备）。
- **角色条目**（`char_model`）：保持 `glossary_term_type::PERSON`（正确）。

> 注：`term_type` 列为 `NOT NULL`，不能留空；`STYLE` 是该字段对文风的正确取值。

### 4.6 translator prompt 强化

`agents.rs::TranslatorAgent::translate` 的 system prompt 增加强制指令（紧跟 `book_prefix` 之后）：

> `The Glossary above maps source terms to their required translations. You MUST use the target_term for every glossary entry that appears in the source. Do NOT retain the original form (e.g. katakana) when a glossary translation exists.`

`build_book_prefix` 现有 fallback 分支（`{source_term} → {target_term}`）对术语条目天然生效（因为术语条目有 `source_term`/`target_term`，且无 `prompt_hint`）。术语 KV 会出现在 book_prefix 中。

### 4.7 QA TermMissing 兜底（补完空壳）

**签名变更**：

```rust
// agents.rs
pub fn check(
    &self,
    segment: &Segment,
    output: &TranslationOutput,
    glossary_source_terms: &[String],   // 新增：本 novel 的原文 term 列表
) -> QaReport
```

**检查逻辑**：对每个 section 译文，若包含任一 `glossary_source_terms` 中的原文（片假名 / 外文），产出 `TermMissing` issue（detail 列出残留的 term）。

**调用方**（`orchestrator.rs::translate_chapter`）：在章首加载本 novel 的 glossary `source_term` 列表（`scope_type=NOVEL`、`status in (APPROVED, FROZEN)`、`source_term` 非空），传入 `qa.check`。复用现有 repair 循环（`MAX_REPAIR_ROUNDS = 2`）。

> 边界：glossary terminology 的 `source_term` 均为原文专有名词（片假名 / 拉丁字母等），不会与中文译文正常字符重叠，`contains` 匹配安全。

### 4.8 改完的数据流

```
bootstrap → TerminologyEntry{ term, target_term, category, description }
         ↓ persist 第5步（新增）
glossary_entries(source_term=原文, target_term=中文译名, description=解释, term_type=映射)
         ↓ build_book_prefix 渲染（fallback 分支：原文 → 译名）
book_prefix: "Glossary:\nパティスリー・コギ → 甜点店Kogi\nタバスコ → 塔巴斯科\n…"
         ↓ 注入 translator system prompt（强化：必须用译名）
全中文译文
         ↓ QaAgent 扫描残留原文 → TermMissing → repair 兜底（2 轮）
落库 chapter_sections.translation_text（全中文，无片假名残留）
```

## 5. 改动文件清单

| 文件 | 改动 |
|---|---|
| `bootstrap/bootstrap_agent.rs` | `TerminologyEntry` 加 `target_term`；两处 system prompt Rules 加 2 条 |
| `bootstrap/mod.rs` | `persist_bootstrap_result` 加 terminology 落库（第 5 步）；文风条目 term_type 改 `STYLE`；新增 `category_to_term_type` helper |
| `agents.rs` | translator system prompt 加强制指令；`QaAgent::check` 签名加 `glossary_source_terms` 并实现 `TermMissing` |
| `orchestrator.rs` | `translate_chapter` 加载 glossary source_terms 传给 QA |

无 migration、无新表、无新依赖。`glossary_entries` 现有 schema 完全够用。

## 6. 测试计划（TDD，每处先写失败测试）

1. **`category_to_term_type`**：location→PLACE，organization/concept/...→TERM，未知→TERM。
2. **`persist_bootstrap_result` terminology 落库**：传入含 N 条 terminology 的 analysis（含 target_term）→ 断言 glossary_entries 多出 N 条、`source_term`/`target_term`/`description`/`term_type` 正确、status=FROZEN、origin=bootstrap_agent。
3. **文风条目 term_type**：persist 后文风条目 `term_type=STYLE`，角色条目 `term_type=PERSON`。
4. **`build_book_prefix` 术语渲染**：插入带 source_term/target_term 的术语条目 → 渲染出 `原文 → 译名`。
5. **`QaAgent::check` TermMissing**：译文含原文 term → fail 且 issue 含 TermMissing；译文用译名 → pass。更新现有 QA 测试调用以适配新签名。
6. **`TerminologyEntry` 反序列化严格**：缺 `target_term` 的 JSON 反序列化失败（保证 LLM 必须产译名）。

## 7. 风险与回滚

- **bootstrap token 成本**：`target_term` 增加每条术语的输出量（27 条 × 几字），可忽略。
- **QA 误报**：极短或与中文重叠的 source_term 理论上可能误报；实际 terminology 均为外文专有名词，风险极低。若出现可在 QA 加最短长度阈值。
- **回滚**：纯代码改动，git revert 即可；已落库的 glossary 术语条目对旧逻辑无害（旧 translator 仅作参考）。
