# Terminology 译名生效 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 bootstrap 产出的 terminology 真正生效——bootstrap 为每个术语产出中文译名 `target_term`，落库 `glossary_entries`，注入 translator 并强制使用，QA 程序兜底拦截残留原文。

**Architecture:** 沿用现有 premium 流水线（bootstrap → glossary → context → translator → QA/repair）。只补三处断层：TerminologyEntry 加 `target_term` 字段、`persist_bootstrap_result` 落库 terminology、QA 实现 `TermMissing`。无新表、无 migration、无新依赖。

**Tech Stack:** Rust, Axum, Sea-ORM, SQLite, schemars（JSON Schema strict）, tokio。

**Spec:** `docs/superpowers/specs/2026-06-29-terminology-translation-design.md`

---

## 约定

- **TDD**：每个任务先写失败测试 → 看它失败 → 最小实现 → 看它通过。
- **不自动 git commit**：遵循项目约定（用户指令），本计划不含 commit 步骤。每个任务以「相关测试通过 + `cargo build` 无新增 warning」收尾。提交时机由用户决定。
- 工作目录：`server/`。所有路径相对 `server/src/`。
- 运行单个测试：`cargo test --lib <test_name>`
- 运行全部：`cargo test --lib`

## 文件结构

| 文件 | 责任 | 本计划改动 |
|---|---|---|
| `modules/translation/premium/bootstrap/bootstrap_agent.rs` | bootstrap 类型 + system prompt | 加 `target_term` 字段；prompt 加 2 条 Rules；新建 tests mod |
| `modules/translation/premium/bootstrap/mod.rs` | bootstrap 编排 + 落库 | `persist_bootstrap_result` 落库 terminology；文风 term_type 改 STYLE；加 `category_to_term_type` helper + 测试 |
| `modules/translation/premium/context.rs` | 4 层上下文构建 | 加术语渲染测试（渲染逻辑已天然生效） |
| `modules/translation/premium/agents.rs` | translator / QA / repair agent | translator prompt 强化；`QaAgent::check` 加 `glossary_source_terms` 参 + 实现 `TermMissing` |
| `modules/translation/premium/orchestrator.rs` | 逐章编排 | 加载 glossary source_terms 传给 QA |

---

## Task 1: `category_to_term_type` 映射 helper

**Files:**
- Modify: `modules/translation/premium/bootstrap/mod.rs`（在 `persist_bootstrap_result` 之前插入私有函数）
- Test: 同文件 `mod tests`

- [ ] **Step 1: 写失败测试**

在 `bootstrap/mod.rs` 的 `mod tests`（约 L437）末尾追加。需先在 tests 顶部 import 加 `use super::category_to_term_type;` 和 `use crate::contants::glossary_term_type;`：

```rust
    #[test]
    fn category_to_term_type_maps_location_to_place() {
        assert_eq!(category_to_term_type("location"), glossary_term_type::PLACE);
        assert_eq!(category_to_term_type("Location"), glossary_term_type::PLACE);
        assert_eq!(category_to_term_type(" LOCATION "), glossary_term_type::PLACE);
    }

    #[test]
    fn category_to_term_type_maps_others_to_term() {
        assert_eq!(category_to_term_type("organization"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("concept"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("artifact"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("ability"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("title"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("other"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("something_unknown"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type(""), glossary_term_type::TERM);
    }
```

- [ ] **Step 2: 运行测试看失败**

Run: `cargo test --lib category_to_term_type`
Expected: 编译失败 `cannot find function category_to_term_type`（函数尚未定义）。

- [ ] **Step 3: 实现 helper**

在 `bootstrap/mod.rs` 的 `pub(super) async fn persist_bootstrap_result`（L343）**之前**插入：

```rust
/// bootstrap terminology 的 category（LLM 自由文本，schema 建议值见 bootstrap prompt）
/// 映射到 glossary_entries.term_type。
/// location → PLACE；其余（organization/concept/artifact/ability/title/other/未知）→ TERM。
fn category_to_term_type(category: &str) -> &'static str {
    use crate::contants::glossary_term_type;
    match category.trim().to_lowercase().as_str() {
        "location" => glossary_term_type::PLACE,
        _ => glossary_term_type::TERM,
    }
}
```

- [ ] **Step 4: 运行测试看通过**

Run: `cargo test --lib category_to_term_type`
Expected: 2 passed.

---

## Task 2: `TerminologyEntry` 加 `target_term` 字段

**Files:**
- Modify: `modules/translation/premium/bootstrap/bootstrap_agent.rs:137-143`
- Test: 同文件新建 `mod tests`

- [ ] **Step 1: 写失败测试**

在 `bootstrap_agent.rs` 文件**末尾**追加 tests mod（该文件目前无 tests）：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminology_entry_requires_target_term() {
        // 缺 target_term 必须反序列化失败（严格模式：保证 LLM 必须产出译名）
        let json = r#"{"term":"タバスコ","category":"concept","description":"辣椒酱"}"#;
        let res: Result<TerminologyEntry, _> = serde_json::from_str(json);
        assert!(res.is_err(), "缺 target_term 必须反序列化失败");
    }

    #[test]
    fn terminology_entry_parses_with_target_term() {
        let json = r#"{"term":"タバスコ","target_term":"塔巴斯科","category":"concept","description":"辣椒酱"}"#;
        let e: TerminologyEntry = serde_json::from_str(json).unwrap();
        assert_eq!(e.term, "タバスコ");
        assert_eq!(e.target_term, "塔巴斯科");
        assert_eq!(e.category, "concept");
    }
}
```

- [ ] **Step 2: 运行测试看失败**

Run: `cargo test --lib terminology_entry`
Expected: 编译失败——`TerminologyEntry` 无 `target_term` 字段，`e.target_term` 不存在。

- [ ] **Step 3: 加字段**

修改 `bootstrap_agent.rs` 的 `TerminologyEntry`（约 L137）为：

```rust
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TerminologyEntry {
    /// 原文专有名词（保留原文，不翻译）。作为 glossary 的 source_term（原文 key）。
    pub term: String,
    /// 该术语在 target_lang 下的标准译名。优先官方/通用中文译名，否则音译或意译。
    /// 不得保留原文形式（如片假名）。
    pub target_term: String,
    /// 分类。使用英文标识符之一：location | artifact | ability | organization | concept | title | other
    pub category: String,
    /// 基于原文证据的简短解释，用 target_lang 写。
    pub description: String,
}
```

- [ ] **Step 4: 运行测试看通过**

Run: `cargo test --lib terminology_entry`
Expected: 2 passed.

- [ ] **Step 5: 全量编译检查**

Run: `cargo build`
Expected: 成功（`BootstrapState`/`BootstrapAnalysis` 用 `..Default` 或直接含 terminology，加必填字段不影响 struct 字面量构造，因为 `Default` 派生给 `target_term=String::default()`）。若 `BootstrapState::default()` 派生正常则无报错。

---

## Task 3: bootstrap system prompt 加 2 条 Rules

**Files:**
- Modify: `modules/translation/premium/bootstrap/bootstrap_agent.rs`（`build_system_prompt_strict` + `build_system_prompt_fallback`）

- [ ] **Step 1: 写失败测试**

在 `bootstrap_agent.rs` 的 `mod tests`（Task 2 已建）追加：

```rust
    #[test]
    fn strict_prompt_instructs_target_term_and_forbids_retention_directive() {
        let p = build_system_prompt_strict("Chinese");
        assert!(p.contains("target_term"), "prompt 应指示产出 target_term: {p}");
        assert!(
            p.contains("style_notes") && p.contains("MUST NOT"),
            "prompt 应约束 style_notes 不得含保留策略: {p}"
        );
    }

    #[test]
    fn fallback_prompt_instructs_target_term_and_forbids_retention_directive() {
        // fallback prompt 需要传入 schema value；用最小合法 schema 即可（只测文本包含）
        let schema = serde_json::json!({"type": "object"});
        let p = build_system_prompt_fallback("Chinese", &schema);
        assert!(p.contains("target_term"), "fallback prompt 也应指示产出 target_term: {p}");
        assert!(p.contains("MUST NOT"));
    }
```

- [ ] **Step 2: 运行测试看失败**

Run: `cargo test --lib prompt_instructs`
Expected: FAIL（断言 `target_term` 不在当前 prompt 文本中）。

- [ ] **Step 3: 改 strict prompt**

在 `build_system_prompt_strict` 的 `# Rules` 段，`- Be concise...` 这条**之前**插入两条（保留其余 Rules 不变）：

```
- For every terminology entry, provide target_term: a translation of the term into target_language. Prefer official/common Chinese translations; otherwise transliterate or translate by meaning. Never leave the original form (e.g. katakana) as the target_term.
- style_notes describes tone/register/narrative voice ONLY. It MUST NOT contain translation directives such as "keep original" or "preserve katakana".
```

- [ ] **Step 4: 改 fallback prompt**

在 `build_system_prompt_fallback` 的 `# Rules` 段做**完全相同**的两条插入（两处 prompt 的 Rules 段内容一致）。

- [ ] **Step 5: 运行测试看通过**

Run: `cargo test --lib prompt_instructs`
Expected: 2 passed.

---

## Task 4: terminology 落库 + 文风 term_type 改 STYLE

**Files:**
- Modify: `modules/translation/premium/bootstrap/mod.rs`（`persist_bootstrap_result`）
- Test: 同文件 `mod tests`

- [ ] **Step 1: 写失败测试**

在 `bootstrap/mod.rs` 的 `mod tests` 顶部 import 追加：

```rust
    use super::bootstrap_agent::TerminologyEntry;
    use crate::contants::glossary_status;
    use crate::contants::glossary_term_type;
```

在 `mod tests` 末尾追加：

```rust
    /// 构造带 2 条 terminology 的 analysis（独立于 sample_analysis，后者不含 terminology）。
    fn analysis_with_terminology() -> BootstrapState {
        let mut state = BootstrapState::default();
        state.source_language = "Japanese".into();
        state.style_notes = "轻松明快".into();
        state.terminology.push(TerminologyEntry {
            term: "タバスコ".into(),
            target_term: "塔巴斯科".into(),
            category: "concept".into(),
            description: "超辣辣椒酱".into(),
        });
        state.terminology.push(TerminologyEntry {
            term: "パティスリー・コギ".into(),
            target_term: "甜点店Kogi".into(),
            category: "location".into(),
            description: "甜点门店".into(),
        });
        state
    }

    #[tokio::test]
    async fn persist_writes_terminology_glossary_with_source_target() {
        let db = setup_test_db().await;
        let novel_id = "n_term";
        let job_id = "j_term";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;

        persist_bootstrap_result(&db, job_id, &analysis_with_terminology(), novel_id)
            .await
            .expect("persist");

        // 取该 novel 下所有 source_term 非空的 glossary（即术语条目，区别于文风/角色的 prompt_hint 条目）
        let terms = OrmGlossaryEntry::Entity::find()
            .filter(OrmGlossaryEntry::Column::ScopeId.eq(novel_id))
            .filter(OrmGlossaryEntry::Column::SourceTerm.is_not_null())
            .all(&db)
            .await
            .expect("query terms");
        assert_eq!(terms.len(), 2, "应落库 2 条术语");

        let by_source: std::collections::HashMap<String, OrmGlossaryEntry::Model> =
            terms.into_iter().map(|m| (m.source_term.clone().unwrap_or_default(), m)).collect();

        let tabasco = by_source.get("タバスコ").expect("含タバスコ");
        assert_eq!(tabasco.target_term.as_deref(), Some("塔巴斯科"));
        assert_eq!(tabasco.term_type, glossary_term_type::TERM); // concept → TERM
        assert_eq!(tabasco.status, glossary_status::FROZEN);

        let kogi = by_source.get("パティスリー・コギ").expect("含パティスリー・コギ");
        assert_eq!(kogi.target_term.as_deref(), Some("甜点店Kogi"));
        assert_eq!(kogi.term_type, glossary_term_type::PLACE); // location → PLACE
    }

    #[tokio::test]
    async fn persist_style_glossary_uses_style_term_type() {
        // 修正现有 bug：文风条目 term_type 应为 STYLE，不是 PERSON
        let db = setup_test_db().await;
        let novel_id = "n_style";
        let job_id = "j_style";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;

        persist_bootstrap_result(&db, job_id, &analysis_with_terminology(), novel_id)
            .await
            .expect("persist");

        // 文风条目：无 source_term，prompt_hint 含「文风翻译提示」
        let style_entry = OrmGlossaryEntry::Entity::find()
            .filter(OrmGlossaryEntry::Column::ScopeId.eq(novel_id))
            .filter(OrmGlossaryEntry::Column::SourceTerm.is_null())
            .all(&db)
            .await
            .expect("query no-source entries")
            .into_iter()
            .find(|e| e.prompt_hint.as_deref().unwrap_or("").contains("文风翻译提示"))
            .expect("文风条目应存在");
        assert_eq!(style_entry.term_type, glossary_term_type::STYLE);
    }
```

> 用内存 `contains` 过滤而非 SQL `like`——避免 sea-orm `ColumnTrait` 无 `.like()` 的编译问题。

- [ ] **Step 2: 运行测试看失败**

Run: `cargo test --lib persist_writes_terminology && cargo test --lib persist_style_glossary`
Expected: `persist_writes_terminology` FAIL（术语未落库，`terms.len()==0`）；`persist_style_glossary` FAIL（term_type 为 "person"）。

- [ ] **Step 3: 文风条目 term_type 改 STYLE**

在 `persist_bootstrap_result` 找到 `let style_model = OrmGlossaryEntry::ActiveModel { ... }`（约 L374-393），把其中的：

```rust
            term_type: Set(glossary_term_type::PERSON.into()),
```

改为：

```rust
            term_type: Set(glossary_term_type::STYLE.into()),
```

（`char_model` 那处的 `PERSON` **保持不变**——角色条目用 PERSON 是对的。）

- [ ] **Step 4: 加 terminology 落库（第 5 步）**

在 `persist_bootstrap_result` 末尾（`char_model.insert(db).await?;` 所在的 `if !analysis.characters.is_empty() { ... }` 块**之后**、函数 `Ok(())` 之前）插入：

```rust
    // 5. 插入术语 glossary：每条 terminology 一行（原文 source_term → 中文 target_term）
    for entry in analysis.terminology.iter() {
        let term_model = OrmGlossaryEntry::ActiveModel {
            id: Set(new_glossary_entry_id()),
            scope_type: Set(glossary_scope_type::NOVEL.into()),
            scope_id: Set(Some(novel_id.into())),
            source_term: Set(Some(entry.term.clone())),
            target_term: Set(Some(entry.target_term.clone())),
            term_type: Set(category_to_term_type(&entry.category).to_string()),
            prompt_hint: NotSet,
            description: Set(Some(entry.description.clone())),
            status: Set(glossary_status::FROZEN.into()),
            origin: Set(glossary_origin::BOOTSTRAP_AGENT.into()),
            priority: Set(glossary_default_priority::BOOTSTRAP_AGENT),
            note: NotSet,
            created_at: Set(now_ts),
            updated_at: Set(now_ts),
        };
        term_model.insert(db).await?;
    }
```

> `now_ts`、`new_glossary_entry_id`、`Set`/`NotSet`、各 `glossary_*` 常量在文件内均已 in scope（见 L9-12、L21、L23 imports）。`category_to_term_type` 是 Task 1 加的同模块私有函数。

- [ ] **Step 5: 运行测试看通过**

Run: `cargo test --lib persist_writes_terminology && cargo test --lib persist_style_glossary`
Expected: 2 passed.

- [ ] **Step 6: 确认未破坏 idempotent 测试**

Run: `cargo test --lib persist_bootstrap_result`
Expected: 全部通过。`persist_bootstrap_result_is_idempotent` 仍断言 2 条（`sample_analysis()` 不含 terminology，不受影响）。若失败，检查是否误改了 `sample_analysis`。

---

## Task 5: `build_book_prefix` 渲染术语 KV（验证天然生效）

**Files:**
- Modify: `modules/translation/premium/context.rs`（新建 tests）
- Test: 同文件

> 渲染逻辑已存在（context.rs:46-53 fallback 分支 `{source_term} → {target_term}`）。本任务加测试锁定行为，防回归。

- [ ] **Step 1: 写失败测试**

在 `context.rs` 末尾追加：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::contants::{
        glossary_default_priority, glossary_origin, glossary_scope_type, glossary_status,
        glossary_term_type,
    };
    use crate::entities::glossary_entries as OrmGlossaryEntry;
    use crate::modules::translation::premium::test_support::setup_test_db;
    use crate::utils::uuid::new_glossary_entry_id;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set};

    async fn seed_term(
        db: &sea_orm::DatabaseConnection,
        novel_id: &str,
        source: &str,
        target: &str,
    ) {
        let now = chrono::Utc::now().timestamp();
        OrmGlossaryEntry::ActiveModel {
            id: Set(new_glossary_entry_id()),
            scope_type: Set(glossary_scope_type::NOVEL.into()),
            scope_id: Set(Some(novel_id.into())),
            source_term: Set(Some(source.into())),
            target_term: Set(Some(target.into())),
            term_type: Set(glossary_term_type::TERM.into()),
            prompt_hint: sea_orm::ActiveValue::NotSet,
            description: sea_orm::ActiveValue::NotSet,
            status: Set(glossary_status::FROZEN.into()),
            origin: Set(glossary_origin::BOOTSTRAP_AGENT.into()),
            priority: Set(glossary_default_priority::BOOTSTRAP_AGENT),
            note: sea_orm::ActiveValue::NotSet,
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(db)
        .await
        .expect("seed term");
    }

    #[tokio::test]
    async fn book_prefix_renders_term_kv_pair() {
        let db = setup_test_db().await;
        seed_term(&db, "n_ctx", "タバスコ", "塔巴斯科").await;

        let ctx = ContextBuilder::new(db);
        let prefix = ctx.build_book_prefix("n_ctx").await.expect("build prefix");

        assert!(
            prefix.contains("タバスコ → 塔巴斯科"),
            "应渲染原文→译名 KV，实际: {prefix}"
        );
    }
}
```

- [ ] **Step 2: 运行测试看通过**

Run: `cargo test --lib book_prefix_renders_term_kv_pair`
Expected: PASS（无需改实现——fallback 分支已天然生效）。

> 若 FAIL（如渲染格式不同），检查 context.rs:46-53，确认术语条目（无 prompt_hint）走 `_ => format!("{} → {}", term, target)` 分支。

---

## Task 6: translator prompt 强化（强制用术语译名）

**Files:**
- Modify: `modules/translation/premium/agents.rs:61-66`（`TranslatorAgent::translate` 的 system prompt）

- [ ] **Step 1: 写失败测试**

在 `agents.rs` 的 `mod tests`（已存在，约 L272）追加：

```rust
    #[test]
    fn translator_system_prompt_requires_glossary_target_term() {
        // translate 是 async 且依赖 LlmClient，不便直接调；
        // 这里复刻其 system 构造逻辑做文本断言。若 prompt 抽成可测函数更好，
        // 但为最小改动，用 \"快照\" 方式：检查关键短语在 translate 源码的 system 模板里。
        // —— 见 Step 3：我们把 system 文本构造抽到自由函数 translator_system_prompt()，
        //    此处直接断言该函数输出。
        let s = translator_system_prompt("Chinese", "Glossary:\nタバスコ → 塔巴斯科", "summary");
        assert!(
            s.contains("MUST use the target_term") || s.contains("must use the target_term"),
            "prompt 应强制使用 glossary target_term: {s}"
        );
    }
```

- [ ] **Step 2: 运行测试看失败**

Run: `cargo test --lib translator_system_prompt_requires`
Expected: 编译失败 `cannot find function translator_system_prompt`。

- [ ] **Step 3: 抽 system 构造函数并加强化指令**

在 `agents.rs` 的 `impl TranslatorAgent` **之前**新增自由函数：

```rust
/// 构造 translator 的 system prompt。抽成自由函数便于对 prompt 文本做断言。
fn translator_system_prompt(target_lang: &str, book_prefix: &str, chapter_prefix: &str) -> String {
    format!(
        "You are a literary translator. Target language: {target_lang}.\n\
         Translate each section, keeping the section ids and order. Output per-section JSON.\n\n\
         {book_prefix}\n\n\
         The Glossary above maps source terms to their required translations. \
         You MUST use the target_term for every glossary entry that appears in the source. \
         Do NOT retain the original form (e.g. katakana) when a glossary translation exists.\n\n\
         Chapter summary: {chapter_prefix}\n\n\
         Output ONLY a JSON object: {{\"sections\":[{{\"id\":...,\"translation\":...}}]}} matching input section ids."
    )
}
```

然后把 `TranslatorAgent::translate`（L61-66）里的 `let system = format!(...)` 整段替换为对该函数的调用：

```rust
        let system = translator_system_prompt(target_lang, book_prefix, chapter_prefix);
```

> `target_lang`（`&self.config.translation_target_language`）、`book_prefix`、`chapter_prefix` 在 `translate` 内均已存在，直接传入。原 format! 里的 `left_context`/`qa_feedback` 属于 user message 部分，不在 system 里，不受影响。

- [ ] **Step 4: 运行测试看通过**

Run: `cargo test --lib translator_system_prompt_requires`
Expected: PASS。

- [ ] **Step 5: 全量回归**

Run: `cargo test --lib`
Expected: 全绿（仅 system 构造方式变化，行为等价）。

---

## Task 7: QA `TermMissing` 实现 + 签名变更

**Files:**
- Modify: `modules/translation/premium/agents.rs`（`QaAgent::check`）
- Modify: 同文件现有 QA 测试（改 3 参调用）

- [ ] **Step 1: 写失败测试**

在 `agents.rs` 的 `mod tests` 追加：

```rust
    #[test]
    fn qa_fails_when_translation_retains_source_term() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![TranslatedSection {
                id: "s0".into(),
                translation: "我用了タバスコ辣椒酱".into(), // 残留原文 term
            }],
        };
        let report = QaAgent.check(&seg, &out, &["タバスコ".into()]);
        assert!(!report.passed);
        assert!(
            report.issues.iter().any(|i| matches!(i.kind, QaIssueKind::TermMissing)),
            "残留原文 term 应触发 TermMissing: {:?}", report.issues
        );
    }

    #[test]
    fn qa_passes_when_translation_uses_target_term() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![TranslatedSection {
                id: "s0".into(),
                translation: "我用了塔巴斯科辣椒酱".into(), // 用译名，无残留
            }],
        };
        let report = QaAgent.check(&seg, &out, &["タバスコ".into()]);
        assert!(report.passed, "用译名不应触发 TermMissing: {:?}", report.issues);
    }

    #[test]
    fn qa_term_missing_empty_glossary_is_no_op() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![TranslatedSection {
                id: "s0".into(),
                translation: "任意译文".into(),
            }],
        };
        let report = QaAgent.check(&seg, &out, &[]); // 空 glossary
        assert!(report.passed);
    }
```

- [ ] **Step 2: 更新现有 QA 测试的调用签名**

`mod tests` 中所有 `QaAgent.check(&seg, &out)`（共 7 处：`qa_passes_when_all_ids_present` / `qa_fails_on_missing_id` / `qa_fails_on_extra_id` / `qa_fails_on_length_ratio_too_short` / `qa_fails_on_id_misalignment` / `qa_fails_on_length_ratio_too_long` / `qa_passes_length_in_normal_range`）全部改为 `QaAgent.check(&seg, &out, &[])`。

- [ ] **Step 3: 运行测试看失败**

Run: `cargo test --lib qa_`
Expected: 编译失败——`check` 当前是 2 参签名。

- [ ] **Step 4: 实现新签名 + TermMissing**

把 `QaAgent::check`（agents.rs:175）改为：

```rust
    pub fn check(
        &self,
        segment: &Segment,
        output: &TranslationOutput,
        glossary_source_terms: &[String],
    ) -> QaReport {
        let mut issues = Vec::new();

        // 1. id 集合匹配
        let expected: std::collections::HashSet<&str> = segment.section_ids().into_iter().collect();
        let actual: std::collections::HashSet<&str> =
            output.sections.iter().map(|s| s.id.as_str()).collect();
        if expected != actual {
            let missing: Vec<&&str> = expected.difference(&actual).collect();
            let extra: Vec<&&str> = actual.difference(&expected).collect();
            issues.push(QaIssue {
                kind: QaIssueKind::IdMismatch,
                detail: format!("missing={:?} extra={:?}", missing, extra),
            });
        }

        // 2. 长度比例（译文/原文，合理区间 0.3-3.0）
        let orig_chars = segment.total_original_chars();
        let trans_chars: usize = output.sections.iter().map(|s| s.translation.chars().count()).sum();
        if orig_chars > 0 {
            let ratio = trans_chars as f64 / orig_chars as f64;
            if ratio < Self::LENGTH_RATIO_MIN || ratio > Self::LENGTH_RATIO_MAX {
                issues.push(QaIssue {
                    kind: QaIssueKind::LengthRatio,
                    detail: format!("译文/原文 = {:.2}（orig={}, trans={}）", ratio, orig_chars, trans_chars),
                });
            }
        }

        // 3. 术语命中：译文不得残留 glossary 原文 term（片假名/外文）
        if !glossary_source_terms.is_empty() {
            let mut retained: Vec<&str> = Vec::new();
            for term in glossary_source_terms {
                if output.sections.iter().any(|s| s.translation.contains(term.as_str())) {
                    retained.push(term);
                }
            }
            if !retained.is_empty() {
                issues.push(QaIssue {
                    kind: QaIssueKind::TermMissing,
                    detail: format!("译文残留原文术语，未用译名：{:?}", retained),
                });
            }
        }

        if issues.is_empty() {
            QaReport::pass()
        } else {
            QaReport::fail(issues)
        }
    }
```

- [ ] **Step 5: 运行测试看通过**

Run: `cargo test --lib qa_`
Expected: 全部 QA 测试通过（新增 3 + 原 7 = 10）。

- [ ] **Step 6: 全量编译（暴露 orchestrator 调用点需更新）**

Run: `cargo build`
Expected: 编译失败——`orchestrator.rs` 调用 `self.qa.check(segment, &out)` 仍是 2 参。这是 Task 8 要修的，**暂不处理**，进入 Task 8。

---

## Task 8: orchestrator 加载 glossary source_terms 传给 QA

**Files:**
- Modify: `modules/translation/premium/orchestrator.rs`（`translate_chapter`）

- [ ] **Step 1: 写失败测试（行为级）**

orchestrator 集成测试较重（需 db + 章节 + segment）。改用更轻的策略：本任务不新增 orchestrator 集成测试，而是依赖 Task 7 已覆盖 `check` 的 TermMissing 行为，且 Step 4 用 `cargo build` + 全量 `cargo test` 保证调用链编译正确、无回归。

> 若需更强保障，可在 orchestrator 现有 tests（L306+）加一个 `translate_chapter` 集成测试，但需 mock LlmClient（TranslatorAgent 依赖 Arc<LlmClient>），成本高、价值低。YAGNI——QA 行为已由 Task 7 锁定。

- [ ] **Step 2: 在 translate_chapter 加载 glossary source_terms**

`orchestrator.rs::translate_chapter` 在取得 `novel_id`（约 L187 `let novel_id = chapter.novel_id.clone();`）**之后**，加载术语列表：

```rust
        // 加载本 novel 的 glossary 原文 term 列表（QA 用：拦截残留原文）
        let glossary_terms: Vec<String> = {
            use crate::contants::{glossary_scope_type, glossary_status};
            use crate::entities::glossary_entries;
            glossary_entries::Entity::find()
                .filter(glossary_entries::Column::ScopeType.eq(glossary_scope_type::NOVEL))
                .filter(glossary_entries::Column::ScopeId.eq(&novel_id))
                .filter(
                    glossary_entries::Column::Status
                        .eq(glossary_status::APPROVED)
                        .or(glossary_entries::Column::Status.eq(glossary_status::FROZEN)),
                )
                .all(&self.db)
                .await?
                .into_iter()
                .filter_map(|e| e.source_term)
                .collect()
        };
```

- [ ] **Step 3: 传给 qa.check**

把 QA 调用处（约 L253）：

```rust
                let report = self.qa.check(segment, &out);
```

改为：

```rust
                let report = self.qa.check(segment, &out, &glossary_terms);
```

- [ ] **Step 4: 全量编译 + 测试**

Run: `cargo build && cargo test --lib`
Expected: 编译成功；全部 65+ 测试通过（无回归）。

- [ ] **Step 5: 最终验证**

Run: `cargo build 2>&1 | grep -i warning | grep -v "unused import"`
Expected: 无与本次改动相关的新 warning（既有 warning 不计）。

---

## 完成标准

- [ ] 全部 8 个 task 完成
- [ ] `cargo test --lib` 全绿
- [ ] `cargo build` 无本次引入的新 warning
- [ ] 数据库体检（可选，需跑一次真实翻译）：翻译完成后 `chapter_sections.translation_text` 不含片假名残留（`SELECT count(*) FROM chapter_sections WHERE translation_text GLOB '*[ヱ-ヿ]*'` 应大幅下降）；`glossary_entries` 出现 `source_term`/`target_term` 非空的术语条目。

## 风险提示

- **Task 7 Step 6 → Task 8**：中间状态 `cargo build` 会失败（签名不匹配），这是预期，必须连续做完 Task 8 才恢复编译。
- **存量数据**：本计划不处理已翻译的 4 章（用户将重新上传重译）。
- **QA 误报**：若某 term 极短且与中文译文偶然重叠，可能误报。当前 terminology 均为外文专有名词，风险极低；如线上出现，在 Task 7 Step 4 的 term 遍历加 `term.chars().count() >= 2` 阈值。
