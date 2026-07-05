# 翻译规范系统设计（Translation Guidelines System）

- 日期：2026-06-30
- 分支：`feat/premium-only`
- 范围：后端 `server/`（前端不在本次范围）
- 前置：流式乱码 bug、术语译名生效、bootstrap 跳过 bug 均已修复并验证

## 1. 背景与问题

premium 精翻在全书验证（137 sections）后，译文质量暴露 4 类问题（非乱码、非原文残留，属「翻译规范」层面）：

1. **敬称混译**：`小佐内さん` → `小佐内-san`（罗马音保留），应为 `小佐内同学`。
2. **专名策略不清**：`オルカ`（杂志名，源自 orca）被译成 `虎鲨`，而人工译本保留英文 `ORCA`。中文读者认片假名吃力，日文专名必译；但无明显中译时，英文比生硬音译更好。人物名则必须译成中文。
3. **文风不对**：不像日文轻小说风格。
4. **人物语气/描写不分** + **对话符号「」遵循差**：小佐内（女生）说话像大老爷们。

## 2. 根因

- **bootstrap 产出的翻译规范薄弱**：`style_notes` 是自由文本，LLM 自由发挥，不全面、质量飘；通用语言规则（敬称、对话符号、专名策略）未系统化注入。
- **prompt 不 language-aware**：当前硬编码日文假设，但项目翻译多源语言（不只日文）。
- **缺 LLM 审校**：`QaAgent` 是纯程序（id/长度/术语），查不出语气/文风；`ReviewerAgent` 骨架 `todo!()` 未实现。

## 3. 目标与非目标

### 目标
- bootstrap 产出**结构化事实**（`source_language` 枚举、每角色 `voice`、术语 `target_term` 遵循专名策略）。
- translator system prompt **language-aware**：通用规则段 + 按 `source_language` 从 map 取的源语言特定规则段。
- QaAgent 加**机械策略检查**（`CharacterNotTranslated`：人物原文残留）。
- 为阶段 2 LLM 审校（ReviewerAgent）预留接口。

### 非目标（YAGNI）
- 不新增 `TranslationGuidelines` 结构（避免与现有 `tone`/`style_notes` 重复——通用规则写 prompt，per-book 用现有字段 + 新 `voice`）。
- 阶段 2 ReviewerAgent 仅在 spec 预留，不细设计（等阶段 1 跑通再 brainstorm）。
- 不重译存量数据。
- 不做前端交互式术语。
- 不加 `HonorificLeak`（罗马音正则太弱，语气/敬称精确判断靠阶段 2 LLM 审校）。

## 4. 设计

### 4.1 `SourceLanguage` 枚举

`BootstrapState.source_language: String` → 枚举：

```rust
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq, Hash)]
pub enum SourceLanguage {
    Japanese,
    English,
    Chinese,
    #[default]
    #[serde(other)]
    Other,
}
```

- `#[serde(other)]`：未知字符串反序列化为 `Other`，不报错（防御性兜底）。
- 默认序列化变体名（`"Japanese"`），**兼容现有 checkpoint** 里的字符串。
- schemars 生成 JSON Schema enum 约束，引导 LLM 产枚举值。
- `Hash`/`Eq`：便于做 map 键。

### 4.2 `CharacterEntry.voice` 字段

```rust
pub struct CharacterEntry {
    pub name: String,        // 原文保留（不变）
    pub role: String,
    pub traits: String,
    pub aliases: Vec<String>,
    pub voice: String,       // 新增：角色说话方式/语气样本（自由文本）
}
```

`voice` 示例：`「小佐内：女生，语气活泼带撒娇，用词少女感，动作描写柔细」`、`「小鸠：男主，内心吐槽多，语气随性直白」`。translator 译对话时据此区分语气。自由文本（和 `traits` 一致风格），不结构化。

### 4.3 bootstrap system prompt 强化

`build_system_prompt_strict` / `build_system_prompt_fallback` 的 Rules 段补充：
- **source_language**：必须是枚举值之一（Japanese/English/Chinese/Other）。
- **voice**：为每个 character 产出 `voice`——该角色的说话方式/语气/用词风格的简述（target_lang 写）。
- **target_term 专名策略**：日文专名必译；无明显中文译名时优先用英文（如 `オルカ → ORCA`）；人物名必须译成中文。英文专名可保留原文。

### 4.4 translator system prompt（language-aware 拼接）

抽自由函数 `translator_system_prompt(target_lang, source_lang, book_prefix, chapter_prefix)`，由通用段 + 源语言特定段拼接：

```rust
/// 按 source_language 取源语言特定规则（编译期 map，match 实现）
fn source_specific_rules(lang: SourceLanguage) -> &'static str {
    match lang {
        SourceLanguage::Japanese => "\
            日语敬称必须译成中文，严禁罗马音保留：さん→同学/小姐、くん→同学、ちゃん→小、先生→老师、様→大人。",
        SourceLanguage::English => "",
        SourceLanguage::Chinese | SourceLanguage::Other => "",
    }
}

fn translator_system_prompt(target_lang: &str, source_lang: SourceLanguage, book_prefix: &str, chapter_prefix: &str) -> String {
    let common = "\
        对话统一用「」。\n\
        专名策略：英文专有名词可保留原文；非英文专名必译；无明显中文译名时用英文；人物名必须译成中文。\n\
        Glossary 中的术语必须使用 target_term；角色对话语气参考已知角色信息中的 voice。\n\
        Output ONLY a JSON object: {\"sections\":[{\"id\":...,\"translation\":...}]} matching input section ids.";
    let specific = source_specific_rules(source_lang);
    format!(
        "You are a literary translator. Target language: {target_lang}.\n\
         Translate each section, keeping ids and order.\n\n\
         Rules:\n{common}\n\nSource-specific ({source_lang:?}):\n{specific}\n\n\
         {book_prefix}\n\nChapter summary: {chapter_prefix}"
    )
}
```

- `common` 段：跨所有源语言（对话「」、专名策略、人物必中、强制 glossary、输出格式）。
- `source_specific` 段：按 `SourceLanguage` 枚举键取（日文才有敬称）。
- `source_lang` 来源：orchestrator 从 `novels.source_language` 读，传给 translator。

### 4.5 落库

- **`source_language`**：`persist_bootstrap_result` 把 `analysis.source_language`（枚举序列化为字符串）写入 `novels.source_language` 列（列已存在、当前可空）。
- **`voice`**：随现有角色 glossary 条目落库——`prompt_hint` 里每角色追加一行 `语气: {voice}`（与现有 `名字/角色画像/角色特点` 同处）。translator 通过 `build_book_prefix` 读到。

### 4.6 QaAgent 加 `CharacterNotTranslated`

`QaIssueKind` 加变体：
```rust
pub enum QaIssueKind {
    IdMismatch,
    TermMissing,
    CharacterNotTranslated,  // 新增
    UnbalancedQuote,
    LengthRatio,
}
```

`QaAgent::check` 增加第 4 类机械检查：扫各 section 译文，若**残留任一 character 原文 name**（完整匹配），产出 `CharacterNotTranslated` issue（detail 含命中 section_id）。

- **character name 列表来源**：orchestrator 从 `translation_jobs.checkpoint_json` 解析 `analysis.characters[].name`，传给 QA（新增参数 `character_names: &[String]`，与现有 `glossary_source_terms` 并列）。
- `is_qa_checkable_term` 同理过滤：character name 若与其中文译名重叠则跳过（一般不会，name 是原文）。
- 边界：机械检查只抓**完整原文残留**（如 `小佐内さん`）；部分译（`小佐内-san`）抓不到——靠阶段 2 LLM 审校。

`QaAgent::check` 签名：
```rust
pub fn check(
    &self,
    segment: &Segment,
    output: &TranslationOutput,
    glossary_source_terms: &[String],
    character_names: &[String],   // 新增
) -> QaReport
```

orchestrator 调用处同步加 `&character_names`。现有 QA 测试调用加 `&[]`。

### 4.7 阶段 2 预留：ReviewerAgent（LLM 章末审校）

- 章末（`finalize_chapter_status` 之前）调用 `ReviewerAgent`（实现 `todo!()` 骨架）。
- system prompt = bootstrap 产出（character voices + tone/style_notes + guidelines）+ 整章原文 + 整章译文。
- LLM 判断：语气一致性（小佐内像不像女生）、文风、对话符号、专名一致性，产出 review report（issues + 建议）。
- 触发问题段重译（复用 repair 机制）或标记 `qa_failed`。
- **本次 spec 不细设计**，仅预留 `ReviewerAgent` 入口与数据来源（voice 已落 glossary、source_language 已落 novels）。

## 5. 改动文件清单

| 文件 | 改动 |
|---|---|
| `bootstrap/bootstrap_agent.rs` | 新增 `SourceLanguage` 枚举；`BootstrapState.source_language` 改型；`CharacterEntry` 加 `voice`；两处 system prompt Rules 加 source_language/voice/专名策略 |
| `bootstrap/mod.rs` | `persist_bootstrap_result` 写 `novels.source_language`；角色 glossary 条目 `prompt_hint` 追加 `语气: {voice}` |
| `agents.rs` | `translator_system_prompt` 改 language-aware（common + `source_specific_rules`）；签名加 `source_lang`；`QaAgent::check` 加 `character_names` 参 + `CharacterNotTranslated` 检查 |
| `types.rs` | `QaIssueKind` 加 `CharacterNotTranslated` |
| `orchestrator.rs` | 读 `novels.source_language` 传 translator；从 checkpoint 解析 character names 传 QA |
| `context.rs` | 角色条目渲染含 voice（现有 `prompt_hint` 渲染，无需改逻辑，落库时已含） |

无 migration、无新表。`novels.source_language` 列已存在。

## 6. 测试计划（TDD）

1. **`SourceLanguage` 反序列化**：枚举值往返；旧字符串 `"Japanese"` 兼容；未知 `"French"` → `Other`（`#[serde(other)]`）。
2. **`source_specific_rules`**：Japanese 返回含「敬称」文本；English 返回对话引号；Chinese/Other 返回空。
3. **`translator_system_prompt`**：含 common（对话「」、专名策略）+ source 特定（Japanese 时含「さん→同学」）；English 时不含敬称。
4. **`CharacterEntry.voice`** 反序列化含 voice 字段。
5. **`persist_bootstrap_result`**：写 `novels.source_language`；角色 glossary `prompt_hint` 含 `语气:` 行。
6. **`QaAgent::check` `CharacterNotTranslated`**：译文残留 character 原文 name → fail + issue；用译名 → pass。现有 QA 测试调用加 `&[]` 适配新签名。

## 7. 风险与回滚

- **bootstrap prompt 改动**：影响 LLM 产出，需实测验证 source_language/voice/target_term 质量。回滚 = git revert。
- **source_language 枚举严格化**：LLM 若产非枚举值，`#[serde(other)]` 兜底为 Other，不致 bootstrap 失败。
- **CharacterNotTranslated 误报**：character name 完整匹配（非子串），误报风险低；若 name 过短可加阈值（参考 `is_qa_checkable_term`）。
- **translator prompt 增长**：common + source 特定增加 token，轻微成本。
- **无 source_language 时**（旧 novel 未 bootstrap）：translator 收到 `Other`/默认，走 common 规则，无 source 特定段——降级但可用。

## 8. 分阶段

- **阶段 1（本 spec）**：4.1–4.6（规范产出 + language-aware prompt + 机械 CharacterNotTranslated）。
- **阶段 2（后续 spec）**：4.7 ReviewerAgent（LLM 审校），待阶段 1 验证后 brainstorm。
