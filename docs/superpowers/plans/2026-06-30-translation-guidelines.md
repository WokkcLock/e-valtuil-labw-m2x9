# 翻译规范系统 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 premium 精翻产出 language-aware 的翻译规范并强制遵循——bootstrap 产 `source_language` 枚举 + 每角色 `voice` + 术语译名遵循专名策略；translator system prompt 按源语言拼接规则；QA 加人物未译机械检查。

**Architecture:** 沿用现有 bootstrap→glossary→context→translator→QA 流水线。不新增 agent（阶段 2 ReviewerAgent 后续 spec）。改动集中在：枚举化的 `source_language`、`CharacterEntry.voice`、language-aware 的 `translator_system_prompt`、QaAgent 加 `CharacterNotTranslated`。

**Tech Stack:** Rust, Sea-ORM, SQLite, schemars, tokio。

**Spec:** `docs/superpowers/specs/2026-06-30-translation-guidelines-design.md`

---

## 约定

- **TDD**：每 task 先写失败测试 → 看失败 → 最小实现 → 看通过。
- **不自动 git commit**（用户约束）。每 task 以「相关测试通过 + `cargo build` 无新增 warning」收尾。
- 工作目录：`server/`，路径相对 `server/src/`。
- 跑测试：`cargo test --lib <name>`；全量：`cargo test --lib`。
- **中间状态 build 失败预期**：Task 6 改 `translate` 签名、Task 7 改 `qa.check` 签名时，同 crate 内调用点未同步会编译失败，连续做完接线 task 即恢复。

## 文件结构

| 文件 | 责任 | 本计划改动 |
|---|---|---|
| `bootstrap/bootstrap_agent.rs` | 类型 + bootstrap prompt | `SourceLanguage` 枚举；`BootstrapState.source_language` 改型；`CharacterEntry.voice`；prompt Rules |
| `bootstrap/mod.rs` | 落库 | `persist_bootstrap_result` 写 `novels.source_language` + 角色 glossary 加 voice |
| `agents.rs` | translator/QA | `source_specific_rules` + `translator_system_prompt` language-aware；`translate`/`repair` 加 source_lang；`QaAgent::check` 加 character_names + `CharacterNotTranslated` |
| `types.rs` | QA 类型 | `QaIssueKind` 加 `CharacterNotTranslated` |
| `orchestrator.rs` | 章节编排 | 读 `novels.source_language` 传 translator；从 checkpoint 解析 character names 传 QA |

---

## Task 1: `SourceLanguage` 枚举 + `BootstrapState.source_language` 改型

**Files:**
- Modify: `modules/translation/premium/bootstrap/bootstrap_agent.rs`
- Test: 同文件 `mod tests`

- [ ] **Step 1: 写失败测试**

在 `bootstrap_agent.rs` 的 `mod tests` 末尾追加：

```rust
    #[test]
    fn source_language_enum_parses_known() {
        let j = r#""Japanese""#;
        let l: super::SourceLanguage = serde_json::from_str(j).unwrap();
        assert!(matches!(l, super::SourceLanguage::Japanese));
    }

    #[test]
    fn source_language_enum_unknown_falls_back_to_other() {
        // 未知语言字符串 → Other（#[serde(other)] 兜底，不报错）
        let j = r#""French""#;
        let l: super::SourceLanguage = serde_json::from_str(j).unwrap();
        assert!(matches!(l, super::SourceLanguage::Other));
    }

    #[test]
    fn bootstrap_state_source_language_backwards_compatible() {
        // 旧 checkpoint 里 source_language 是 "Japanese" 字符串 → 反序列化为枚举 Japanese
        let j = r#"{"source_language":"Japanese","genre":"g","tone":"t","narration":"n","characters":[],"terminology":[],"worldbuilding":"","style_notes":"","chapter_summary":"","open_questions":[],"motifs":[]}"#;
        let s: super::BootstrapState = serde_json::from_str(j).unwrap();
        assert!(matches!(s.source_language, super::SourceLanguage::Japanese));
    }
```

- [ ] **Step 2: 运行测试看失败**

Run: `cargo test --lib source_language_enum`
Expected: 编译失败——`SourceLanguage` 不存在 / `source_language` 类型不匹配。

- [ ] **Step 3: 加枚举 + 改型**

在 `bootstrap_agent.rs` 顶部（`use` 之后、`ChapterSegment` 之前）加枚举：

```rust
/// 源文本语言。用于 translator system prompt 按语言拼接规则段。
/// `#[serde(other)]` 兜底未知字符串为 Other，兼容 LLM 偶发产出非枚举值。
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

把 `BootstrapState.source_language` 字段类型改掉：

```rust
    /// Detected language of the source text.
    pub source_language: SourceLanguage,
```

（删掉原 `pub source_language: String`。）

- [ ] **Step 4: 运行测试看通过**

Run: `cargo test --lib source_language`
Expected: 3 passed。

- [ ] **Step 5: 全量编译检查**

Run: `cargo build`
Expected: 可能有下游编译错误（persist 落库、translator 等用到 source_language），先不修，记录报错点——后续 task 处理。若仅 `lib`（非 test）编译过即可。

---

## Task 2: `CharacterEntry.voice` 字段

**Files:**
- Modify: `modules/translation/premium/bootstrap/bootstrap_agent.rs`（`CharacterEntry`）

- [ ] **Step 1: 写失败测试**

在 `mod tests` 追加：

```rust
    #[test]
    fn character_entry_requires_voice() {
        // 缺 voice 必须反序列化失败（严格：保证 LLM 必产语气）
        let j = r#"{"name":"小佐内さん","role":"protagonist","traits":"女生"}"#;
        let res: Result<super::CharacterEntry, _> = serde_json::from_str(j);
        assert!(res.is_err(), "缺 voice 必须反序列化失败");
    }

    #[test]
    fn character_entry_parses_with_voice() {
        let j = r#"{"name":"小佐内さん","role":"protagonist","traits":"女生","voice":"语气活泼带撒娇"}"#;
        let e: super::CharacterEntry = serde_json::from_str(j).unwrap();
        assert_eq!(e.voice, "语气活泼带撒娇");
    }
```

- [ ] **Step 2: 运行测试看失败**

Run: `cargo test --lib character_entry_requires_voice`
Expected: 编译失败——`voice` 字段不存在。

- [ ] **Step 3: 加字段**

`CharacterEntry` 加字段（在 `aliases` 之后）：

```rust
    /// 该角色的说话方式/语气/用词风格（target_lang 写）。translator 据此区分人物语气。
    pub voice: String,
```

- [ ] **Step 4: 运行测试看通过**

Run: `cargo test --lib character_entry`
Expected: 2 passed。

---

## Task 3: bootstrap system prompt 加规则

**Files:**
- Modify: `modules/translation/premium/bootstrap/bootstrap_agent.rs`（`build_system_prompt_strict` + `build_system_prompt_fallback`）

- [ ] **Step 1: 写失败测试**

在 `mod tests` 追加：

```rust
    #[test]
    fn strict_prompt_guides_source_language_voice_and_proper_nouns() {
        let p = super::build_system_prompt_strict("Chinese");
        assert!(p.contains("source_language"), "应指示产 source_language: {p}");
        assert!(p.contains("voice"), "应指示产 voice: {p}");
        assert!(p.contains("target_term") && p.contains("English"), "专名策略应提到 English: {p}");
    }
```

- [ ] **Step 2: 运行测试看失败**

Run: `cargo test --lib strict_prompt_guides_source_language`
Expected: FAIL（当前 prompt 未含这些指示）。

- [ ] **Step 3: 改两处 prompt 的 Rules 段**

在 `build_system_prompt_strict` 和 `build_system_prompt_fallback` 的 `# Rules` 段，`- Be concise...` 之前，插入三条（两处一致）：

```
- source_language MUST be one of: Japanese, English, Chinese, Other.
- For every character, provide voice: a brief description of that character's speech style / tone / register, written in target_language.
- For every terminology entry's target_term: translate non-English proper nouns; KEEP English proper nouns as-is when there is no natural Chinese rendering (e.g. a magazine name like ORCA); ALWAYS translate character names into Chinese.
```

- [ ] **Step 4: 运行测试看通过**

Run: `cargo test --lib strict_prompt_guides_source_language`
Expected: PASS。

---

## Task 4: persist 写 `source_language` + 角色 voice

**Files:**
- Modify: `modules/translation/premium/bootstrap/mod.rs`（`persist_bootstrap_result`）

- [ ] **Step 1: 写失败测试**

在 `bootstrap/mod.rs` 的 `mod tests` 追加（复用现有 `seed_novel`/`seed_job`/`setup_test_db`，参考 `analysis_with_terminology` 模式）：

```rust
    use crate::entities::novels as OrmNovel;

    fn analysis_with_voice_and_lang() -> BootstrapState {
        let mut state = BootstrapState::default();
        state.source_language = super::bootstrap_agent::SourceLanguage::Japanese;
        state.style_notes = "文风".into();
        state.characters.push(super::bootstrap_agent::CharacterEntry {
            name: "小佐内さん".into(),
            role: "protagonist".into(),
            traits: "女生".into(),
            aliases: vec![],
            voice: "语气活泼带撒娇".into(),
        });
        state
    }

    #[tokio::test]
    async fn persist_writes_source_language_to_novel() {
        let db = setup_test_db().await;
        let novel_id = "n_lang";
        let job_id = "j_lang";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;

        persist_bootstrap_result(&db, job_id, &analysis_with_voice_and_lang(), novel_id)
            .await
            .expect("persist");

        let novel = OrmNovel::Entity::find_by_id(novel_id).one(&db).await.unwrap().unwrap();
        assert_eq!(novel.source_language.as_deref(), Some("Japanese"));
    }

    #[tokio::test]
    async fn persist_character_glossary_contains_voice() {
        let db = setup_test_db().await;
        let novel_id = "n_voice";
        let job_id = "j_voice";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;

        persist_bootstrap_result(&db, job_id, &analysis_with_voice_and_lang(), novel_id)
            .await
            .expect("persist");

        let char_entry = OrmGlossaryEntry::Entity::find()
            .filter(OrmGlossaryEntry::Column::ScopeId.eq(novel_id))
            .filter(OrmGlossaryEntry::Column::TermType.eq("person"))
            .one(&db).await.unwrap().unwrap();
        assert!(char_entry.prompt_hint.unwrap().contains("语气: 语气活泼带撒娇"));
    }
```

- [ ] **Step 2: 运行测试看失败**

Run: `cargo test --lib persist_writes_source_language && cargo test --lib persist_character_glossary_contains_voice`
Expected: FAIL（source_language 未写 novel；prompt_hint 不含 voice）。

- [ ] **Step 3: 角色条目 prompt_hint 加 voice**

在 `persist_bootstrap_result` 的角色循环里，`format!` 拼接处加 `语气`：

```rust
            let mut entry_glossary = format!(
                "角色{}\n名字: {}\n角色画像: {}\n角色特点: {}\n语气: {}",
                idx + 1,
                entry.name,
                entry.role,
                entry.traits,
                entry.voice
            );
```

- [ ] **Step 4: 写 source_language 到 novel**

在 `persist_bootstrap_result` 开头（job 状态置 translating 之后、幂等清理之前或之后均可）加：

```rust
    // 把 source_language 写入 novels 表（translator 据此拼 source 特定规则段）
    OrmNovel::Entity::update_many()
        .col_expr(
            OrmNovel::Column::SourceLanguage,
            Expr::value(analysis.source_language.as_db_str()),
        )
        .filter(OrmNovel::Column::Id.eq(novel_id))
        .exec(db)
        .await?;
```

> `as_db_str()` 在 Task 1 加 `SourceLanguage` 枚举时一并实现（见 Task 1 Step 3 补充）。persist 顶部需 `use crate::entities::novels as OrmNovel;`（若未 in scope）。

**Task 1 Step 3 补充**：加枚举时同时实现 `as_db_str`：

```rust
impl SourceLanguage {
    /// 序列化为字符串供落库（novels.source_language 列）。
    pub fn as_db_str(&self) -> &'static str {
        match self {
            SourceLanguage::Japanese => "Japanese",
            SourceLanguage::English => "English",
            SourceLanguage::Chinese => "Chinese",
            SourceLanguage::Other => "Other",
        }
    }
}
```

- [ ] **Step 5: 运行测试看通过**

Run: `cargo test --lib persist_writes_source_language && cargo test --lib persist_character_glossary_contains_voice`
Expected: 2 passed。

- [ ] **Step 6: 回归**

Run: `cargo test --lib persist_bootstrap_result`
Expected: 全过（含 idempotent 等）。

---

## Task 5: `source_specific_rules` + `translator_system_prompt` language-aware

**Files:**
- Modify: `modules/translation/premium/agents.rs`

- [ ] **Step 1: 写失败测试**

在 `agents.rs` 的 `mod tests` 追加：

```rust
    #[test]
    fn source_specific_rules_japanese_has_honorifics() {
        use crate::modules::translation::premium::bootstrap::SourceLanguage;
        let r = super::source_specific_rules(SourceLanguage::Japanese);
        assert!(r.contains("さん") && r.contains("同学"), "日文段应有敬称规则: {r}");
    }

    #[test]
    fn translator_system_prompt_is_language_aware() {
        use crate::modules::translation::premium::bootstrap::SourceLanguage;
        let p = super::translator_system_prompt(
            "Chinese",
            SourceLanguage::Japanese,
            "Glossary:\nタバスコ → 塔巴斯科",
            "summary",
        );
        // common 段（跨源语言）
        assert!(p.contains("「」"), "common 应含对话符号: {p}");
        assert!(p.contains("人物名必须译成中文"));
        // source 特定段（日文）
        assert!(p.contains("さん→同学"));
    }

    #[test]
    fn translator_system_prompt_english_has_no_honorifics() {
        use crate::modules::translation::premium::bootstrap::SourceLanguage;
        let p = super::translator_system_prompt(
            "Chinese", SourceLanguage::English, "Glossary:", "summary",
        );
        assert!(!p.contains("さん→同学"), "英文段不应含日文敬称: {p}");
    }
```

- [ ] **Step 2: 运行测试看失败**

Run: `cargo test --lib source_specific_rules`
Expected: 编译失败——`source_specific_rules` 不存在；`translator_system_prompt` 签名不匹配（少 source_lang）。

- [ ] **Step 3: 加 `source_specific_rules` + 改 `translator_system_prompt`**

在 `agents.rs` 替换现有 `translator_system_prompt` 函数为：

```rust
/// 按 source_language 取源语言特定规则段（编译期 map，match 实现）。
fn source_specific_rules(lang: SourceLanguage) -> &'static str {
    use crate::modules::translation::premium::bootstrap::SourceLanguage;
    match lang {
        SourceLanguage::Japanese => "\
            日语敬称必须译成中文，严禁罗马音保留：さん→同学/小姐、くん→同学、ちゃん→小、先生→老师、様→大人。",
        SourceLanguage::English | SourceLanguage::Chinese | SourceLanguage::Other => "",
    }
}

/// 构造 translator 的 system prompt（language-aware：common 规则 + source 特定规则）。
fn translator_system_prompt(
    target_lang: &str,
    source_lang: SourceLanguage,
    book_prefix: &str,
    chapter_prefix: &str,
) -> String {
    let common = "\
        Rules:\n\
        - 对话统一用「」。\n\
        - 专名策略：英文专有名词可保留原文；非英文专名必译；无明显中文译名时用英文；人物名必须译成中文。\n\
        - Glossary 中的术语必须使用 target_term；角色对话语气参考已知角色信息中的 voice。\n\
        - Output ONLY a JSON object: {\"sections\":[{\"id\":...,\"translation\":...}]} matching input section ids.";
    let specific = source_specific_rules(source_lang);
    format!(
        "You are a literary translator. Target language: {target_lang}.\n\
         Translate each section, keeping the section ids and order.\n\n\
         {common}\n\nSource-specific:\n{specific}\n\n\
         {book_prefix}\n\nChapter summary: {chapter_prefix}"
    )
}
```

文件顶部加 import（若未在作用域）：
```rust
use crate::modules::translation::premium::bootstrap::SourceLanguage;
```

- [ ] **Step 4: 运行测试看通过**

Run: `cargo test --lib source_specific_rules && cargo test --lib translator_system_prompt`
Expected: 3 passed。

- [ ] **Step 5: 全量编译（暴露 translate 调用点待 Task 6 修）**

Run: `cargo build`
Expected: 失败——`TranslatorAgent::translate` 调 `translator_system_prompt` 时少传 `source_lang`。这是 Task 6 要修的，**暂不处理**。

---

## Task 6: `translate`/`repair` 加 `source_lang` + orchestrator 读 `novels.source_language`

**Files:**
- Modify: `modules/translation/premium/agents.rs`（`translate` / `repair` 签名）
- Modify: `modules/translation/premium/orchestrator.rs`（读 novel + 传参）

- [ ] **Step 1: 改 `translate` 签名**

`TranslatorAgent::translate` 加 `source_lang: SourceLanguage` 参数（建议放 `chapter_prefix` 后）：

```rust
    pub async fn translate(
        &self,
        segment: &Segment,
        book_prefix: &str,
        chapter_prefix: &str,
        source_lang: SourceLanguage,
        left_context: Option<&str>,
        qa_feedback: Option<&str>,
    ) -> anyhow::Result<TranslationOutput> {
```

函数体内 `let system = translator_system_prompt(target_lang, book_prefix, chapter_prefix);` 改为：

```rust
        let system = translator_system_prompt(target_lang, source_lang, book_prefix, chapter_prefix);
```

- [ ] **Step 2: 改 `repair` 签名**

`RepairAgent::repair` 同样加 `source_lang: SourceLanguage`，透传给 `translator.translate`：

```rust
    pub async fn repair(
        &self,
        segment: &Segment,
        book_prefix: &str,
        chapter_prefix: &str,
        source_lang: SourceLanguage,
        left_context: Option<&str>,
        qa_report: &QaReport,
    ) -> anyhow::Result<TranslationOutput> {
        let feedback = qa_report.to_feedback();
        self.translator
            .translate(segment, book_prefix, chapter_prefix, source_lang, left_context, Some(&feedback))
            .await
    }
```

- [ ] **Step 3: orchestrator 读 novel.source_language + 传 translate/repair**

在 `orchestrator.rs::translate_chapter` 取得 `novel_id`（约 L196）后，加载 source_language：

```rust
        // 读 novel.source_language（bootstrap 落库），供 translator 拼 source 特定规则段
        let source_lang = {
            use crate::entities::novels;
            use crate::modules::translation::premium::bootstrap::SourceLanguage;
            novels::Entity::find_by_id(&novel_id)
                .one(&self.db)
                .await?
                .and_then(|n| n.source_language)
                .and_then(|s| serde_json::from_str::<SourceLanguage>(&format!("\"{s}\"")).ok())
                .unwrap_or(SourceLanguage::Other)
        };
```

> `format!("\"{s}\"")` 把 `"Japanese"` 包成 JSON 字符串字面量，复用 serde 反序列化（与 db 存的 `"Japanese"` 对齐）。

把 translator 调用（约 L272）改为加 `source_lang`：

```rust
                .translate(segment, &book_prefix, &chapter_prefix, source_lang, left_context.as_deref(), None)
```

把 repair 调用（约 L258 附近 `self.repair.repair(...)`）同样加 `source_lang`。

- [ ] **Step 4: 全量编译 + 测试**

Run: `cargo build && cargo test --lib`
Expected: 编译通过；全量测试过（`translator_system_prompt` 旧测试 `translator_system_prompt_requires_glossary_target_term` 若因签名变了失败，更新它：加 `SourceLanguage::Other` 参数并调整断言为新的 common 文本，如 `assert!(s.contains("人物名必须译成中文"))`）。

---

## Task 7: `QaIssueKind::CharacterNotTranslated` + `QaAgent::check` 加 character_names

**Files:**
- Modify: `modules/translation/premium/types.rs`（`QaIssueKind`）
- Modify: `modules/translation/premium/agents.rs`（`QaAgent::check`）

- [ ] **Step 1: 写失败测试**

在 `agents.rs` 的 `mod tests` 追加：

```rust
    #[test]
    fn qa_fails_when_translation_retains_character_name() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![TranslatedSection {
                id: "s0".into(),
                translation: "小佐内さん忽然说话".into(),  // 残留人物原文 name
            }],
        };
        let report = QaAgent.check(&seg, &out, &[], &["小佐内さん".into()]);
        assert!(!report.passed);
        assert!(report.issues.iter().any(|i| matches!(i.kind, QaIssueKind::CharacterNotTranslated)));
    }

    #[test]
    fn qa_passes_when_character_translated() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![TranslatedSection {
                id: "s0".into(),
                translation: "小佐内同学忽然说话".into(),  // 译成中文
            }],
        };
        let report = QaAgent.check(&seg, &out, &[], &["小佐内さん".into()]);
        assert!(report.passed, "译成中文不应触发: {:?}", report.issues);
    }
```

- [ ] **Step 2: 改现有 QA 测试调用签名**

`mod tests` 中所有 `QaAgent.check(&seg, &out, &glossary_terms_or_empty)` 调用（现有用例都是 3 参）改为 4 参，末尾加 `&[]`（空 character_names）。可用 `grep -n "QaAgent.check" src/modules/translation/premium/agents.rs` 定位全部。

- [ ] **Step 3: 运行测试看失败**

Run: `cargo test --lib qa_fails_when_translation_retains`
Expected: 编译失败——`CharacterNotTranslated` 不存在 / `check` 签名不匹配。

- [ ] **Step 4: 加 `QaIssueKind` 变体**

`types.rs` 的 `QaIssueKind` 加：

```rust
    /// 译文残留人物原文 name（人物未译成中文）
    CharacterNotTranslated,
```

- [ ] **Step 5: 改 `QaAgent::check` 签名 + 加检查**

`agents.rs` 的 `QaAgent::check` 加第 4 参 `character_names: &[String]`，并在术语检查之后追加人物检查：

```rust
    pub fn check(
        &self,
        segment: &Segment,
        output: &TranslationOutput,
        glossary_source_terms: &[String],
        character_names: &[String],
    ) -> QaReport {
        // ...（现有 id / 长度 / 术语 TermMissing 检查保持不变）...

        // 4. 人物未译：译文残留 character 原文 name
        if !character_names.is_empty() {
            let mut retained: Vec<(String, Vec<String>)> = Vec::new();
            for name in character_names {
                if name.chars().count() < 2 {
                    continue;  // 过短跳过，防误匹配
                }
                let hits: Vec<String> = output.sections.iter()
                    .filter(|s| s.translation.contains(name.as_str()))
                    .map(|s| s.id.clone())
                    .collect();
                if !hits.is_empty() {
                    retained.push((name.clone(), hits));
                }
            }
            if !retained.is_empty() {
                issues.push(QaIssue {
                    kind: QaIssueKind::CharacterNotTranslated,
                    detail: format!("译文残留人物原文（name, section_ids）：{:?}", retained),
                });
            }
        }

        // ...（现有 pass/fail 收尾）...
    }
```

- [ ] **Step 6: 运行测试看通过**

Run: `cargo test --lib qa_`
Expected: 全部 QA 测试通过（含新增 2 + 原有用例）。

- [ ] **Step 7: 全量编译（暴露 orchestrator 调用待 Task 8 修）**

Run: `cargo build`
Expected: 失败——`orchestrator.rs` 调 `qa.check(segment, &out, &glossary_terms)` 仍是 3 参。Task 8 修，**暂不处理**。

---

## Task 8: orchestrator 加载 character_names 传 QA

**Files:**
- Modify: `modules/translation/premium/orchestrator.rs`

- [ ] **Step 1: 加载 character_names**

在 `translate_chapter` 加载 `glossary_terms` 之后，从 checkpoint 解析 character names：

```rust
        // 加载 character 原文 name 列表（QA 用：拦截人物未译）
        let character_names: Vec<String> = {
            use crate::entities::translation_jobs as J;
            use crate::modules::translation::premium::bootstrap_agent::CheckpointState;
            J::Entity::find()
                .filter(J::Column::NovelId.eq(&novel_id))
                .filter(J::Column::JobKind.eq("premium"))
                .one(&self.db)
                .await?
                .and_then(|j| serde_json::from_str::<CheckpointState>(&j.checkpoint_json).ok())
                .map(|ck| ck.analysis.characters.into_iter().map(|c| c.name).collect())
                .unwrap_or_default()
        };
```

> `CheckpointState` / `BootstrapState` 已 `pub`（bootstrap 模块 re-export）。若 `bootstrap_agent` 路径不可见，用 `crate::modules::translation::premium::bootstrap::CheckpointState`（确认 re-export，必要时在 `bootstrap/mod.rs` 加 `pub use bootstrap_agent::CheckpointState;`）。

- [ ] **Step 2: 传给 qa.check**

把 QA 调用（约 L293）改为：

```rust
                let report = self.qa.check(segment, &out, &glossary_terms, &character_names);
```

- [ ] **Step 3: 全量编译 + 测试**

Run: `cargo build && cargo test --lib`
Expected: 编译通过，全量测试通过（无回归）。

- [ ] **Step 4: 最终验证**

Run: `cargo build 2>&1 | grep -i warning | grep -v "unused import"`
Expected: 无本次改动相关的新 warning。

---

## 完成标准

- [ ] 全部 8 task 完成
- [ ] `cargo test --lib` 全绿
- [ ] `cargo build` 无本次引入的新 warning
- [ ] 端到端验证（需实跑）：重传一本书后查——
  - `SELECT source_language FROM novels;` 有值（如 `Japanese`）
  - 角色 glossary `prompt_hint` 含 `语气:`
  - 译文不再出现 `-san`/残留人物原文（`小佐内同学` 而非 `小佐内-san`/`小佐内さん`）

## 风险提示

- **Task 5 → 6 / Task 7 → 8 中间 build 失败**：签名未同步，连续做完接线 task 即恢复。
- **`voice` 必填**：旧 checkpoint（无 voice）反序列化会失败——只影响未重传的旧 novel，用户将重传，可接受。
- **端到端质量**：prompt 改动影响 LLM 产出，需实跑验证 source_language/voice/敬称/专名质量。
- **阶段 2 ReviewerAgent**：本计划不含（后续 spec）。
