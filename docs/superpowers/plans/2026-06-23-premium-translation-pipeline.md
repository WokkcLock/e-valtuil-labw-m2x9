# Premium 翻译流水线 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 实现 bootstrap 之后的正式翻译流水线 —— Orchestrator 逐章逐 segment 翻译，Translator→QA→Repair 中等流水线，segment 粒度 + id 对齐 strict 输出，译文存 `chapters.translation_text`。

**Architecture:** segment 粒度翻译（复用 bootstrap `get_segments` 逻辑）；translator 用 response_format strict 输出 per-section `{id, translation}`（复用 LlmClient 两阶段兜底）；QA 纯程序检查；译文按 section idx 拼接存章级。全串行。

**Tech Stack:** Rust, Axum, Sea-ORM, serde_json, schemars, async-trait。

**Spec:** `docs/superpowers/specs/2026-06-23-premium-translation-pipeline-design.md`

---

## 设计调整说明（plan 细化 spec）

- **translator/qa/repair 用 typed 方法**（`translate(...)` / `check(...)` / `repair(...)`），**不 impl `TranslationAgent` trait 的 string-based `run(ctx)`** —— `AgentContext{prompt:String}` / `AgentOutput{content:String}` 装不下 segment + TranslationOutput 等 typed 数据。trait 定义保留（未用，后续 Reviewer/Curator 或废弃）。
- translator/repair struct 加字段（`Arc<LlmClient>` + `Arc<Config>` + 缓存 schema）。
- `load_chapters_in_order` 修正为按 `Column::Idx` 排序（原 `Column::Id` 错误，Id 是 UUID 不保证顺序）。

## 文件结构

| 文件 | 责任 | 操作 |
|------|------|------|
| `config.rs` | `translation_segment_size` 字段 | 加字段 |
| `premium/types.rs`（新） | `TranslationOutput`/`TranslatedSection`/`QaReport`/`QaIssue`/`Segment` 类型 | 新建 |
| `premium/segment.rs`（新） | `split_into_segments` 共用 helper | 新建 |
| `premium/context.rs` | `build_book_prefix`/`build_chapter_prefix` 实现 | 填实 todo! |
| `premium/agents.rs` | Translator/Qa/Repair typed 方法 | 改造（加字段 + typed 方法） |
| `premium/orchestrator.rs` | `run_chapter_loop`/`translate_chapter` 编排 | 填实 |
| `premium/mod.rs` | `PremiumPipeline::run` 接入 orchestrator | 取消注释 |

---

## Task 1: config `translation_segment_size`

**Files:**
- Modify: `server/src/config.rs`

- [ ] **Step 1: `LlmProviderConfig` 加字段**

找到 `LlmProviderConfig`（约 config.rs:62-77），在 `segment_size` 后加：

```rust
    pub segment_size: usize,
    /// 翻译 segment 目标大小（scalar 数）；翻译输出规模相关，默认 10000
    pub translation_segment_size: usize,
```

- [ ] **Step 2: `RawProviderConfig` 加字段 + 反序列化默认**

找到 `RawProviderConfig`（config.rs 末尾的 `#[derive(Deserialize)] struct RawProviderConfig`），加：

```rust
    #[serde(default = "default_translation_segment_size")]
    translation_segment_size: usize,
```

并在 config.rs 的 default 函数区（如 `default_segment_size` 旁）加：

```rust
fn default_translation_segment_size() -> usize {
    10000
}
```

- [ ] **Step 3: `RawProviderConfig → LlmProviderConfig` 转换处透传**

找到转换处（`from_raw` 或类似，构造 `LlmProviderConfig { segment_size, ... }`），补 `translation_segment_size: p.translation_segment_size`。

- [ ] **Step 4: 编译验证**

Run: `cd server && cargo build 2>&1 | grep -E "error|missing field"`
Expected: 成功（若有 `missing field translation_segment_size`，在构造 LlmProviderConfig 处补 `translation_segment_size: ...`）。

- [ ] **Step 5: Commit**

```bash
cd server && git add src/config.rs && git commit -m "feat(config): add translation_segment_size (default 10000)"
```

---

## Task 2: premium 类型定义（`types.rs` 新建）

**Files:**
- Create: `server/src/modules/translation/premium/types.rs`
- Modify: `server/src/modules/translation/premium/mod.rs`（加 `pub mod types;`）

- [ ] **Step 1: 新建 `types.rs`**

```rust
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// translator 的 response_format strict 输出：per-section 译文，id 对齐
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TranslationOutput {
    pub sections: Vec<TranslatedSection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TranslatedSection {
    /// 对齐输入的 section id
    pub id: String,
    /// 该 section 的译文
    pub translation: String,
}

/// QA 程序检查报告
#[derive(Debug, Clone)]
pub struct QaReport {
    pub passed: bool,
    pub issues: Vec<QaIssue>,
}

#[derive(Debug, Clone)]
pub struct QaIssue {
    pub kind: QaIssueKind,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub enum QaIssueKind {
    /// 输出 section id 集合 != 输入
    IdMismatch,
    /// 术语未命中
    TermMissing,
    /// 引号不配对
    UnbalancedQuote,
    /// 长度比例异常
    LengthRatio,
}

impl QaReport {
    pub fn fail(issues: Vec<QaIssue>) -> Self {
        Self { passed: false, issues }
    }
    pub fn pass() -> Self {
        Self { passed: true, issues: vec![] }
    }
    /// 给 repair 的文本反馈
    pub fn to_feedback(&self) -> String {
        self.issues
            .iter()
            .map(|i| format!("- {:?}: {}", i.kind, i.detail))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// 一个翻译 segment：多 section 合并
#[derive(Debug, Clone)]
pub struct Segment {
    /// section 的 (idx, id, 原文)
    pub sections: Vec<(usize, String, String)>,
}
impl Segment {
    pub fn section_ids(&self) -> Vec<&str> {
        self.sections.iter().map(|(_, id, _)| id.as_str()).collect()
    }
    pub fn original_text_marked(&self) -> String {
        // 带 [Section <id>] 标记的拼接，给 LLM
        self.sections
            .iter()
            .map(|(_, id, text)| format!("[Section {}]\n{}", id, text))
            .collect::<Vec<_>>()
            .join("\n\n")
    }
    pub fn total_original_chars(&self) -> usize {
        self.sections.iter().map(|(_, _, t)| t.chars().count()).sum()
    }
}
```

- [ ] **Step 2: `mod.rs` 注册模块**

在 `premium/mod.rs` 的 `pub mod` 区加：

```rust
pub mod types;
```

- [ ] **Step 3: 编译验证**

Run: `cd server && cargo build 2>&1 | tail -3`
Expected: 成功。

- [ ] **Step 4: Commit**

```bash
cd server && git add src/modules/translation/premium/types.rs src/modules/translation/premium/mod.rs
git commit -m "feat(premium): add types (TranslationOutput/QaReport/Segment)"
```

---

## Task 3: `split_into_segments` helper（TDD）

**Files:**
- Create: `server/src/modules/translation/premium/segment.rs`
- Modify: `server/src/modules/translation/premium/mod.rs`（加 `pub mod segment;`）

- [ ] **Step 1: 写失败测试**（在 `segment.rs` 末尾）

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn sec(idx: usize, id: &str, chars: usize) -> (usize, String, String) {
        (idx, id.into(), "あ".repeat(chars))
    }

    #[test]
    fn split_basic_accumulation() {
        // 每个 400 字，target 1000 → 前两个合并(800)，第三个单独(400)
        let sections = vec![sec(0, "s0", 400), sec(1, "s1", 400), sec(2, "s2", 400)];
        let segs = split_into_segments(&sections, 1000);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].sections.len(), 2); // s0+s1
        assert_eq!(segs[1].sections.len(), 1); // s2
    }

    #[test]
    fn split_single_oversized_alone() {
        // 单个超过 target 也单独成组
        let sections = vec![sec(0, "s0", 2000)];
        let segs = split_into_segments(&sections, 1000);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].sections.len(), 1);
    }

    #[test]
    fn split_preserves_idx_order() {
        let sections = vec![sec(0, "s0", 100), sec(1, "s1", 100)];
        let segs = split_into_segments(&sections, 1000);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].sections[0].0, 0);
        assert_eq!(segs[0].sections[1].0, 1);
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd server && cargo test --lib premium::segment`
Expected: 编译失败（`split_into_segments` 未定义）。

- [ ] **Step 3: 实现 `split_into_segments`**

`segment.rs` 文件开头（测试之前）：

```rust
use super::types::Segment;

/// 把 sections 按 scalar(字符) 累积到 target_size 拆成多组。
/// 单个超限的 section 单独成组。保持 idx 顺序。
pub fn split_into_segments(
    sections: &[(usize, String, String)],
    target_size: usize,
) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    let mut buf: Vec<(usize, String, String)> = Vec::new();
    let mut buf_chars: usize = 0;
    for sec in sections {
        let chars = sec.2.chars().count();
        // buf 非空 且 加入后超 target → 先 flush
        if !buf.is_empty() && buf_chars + chars > target_size {
            out.push(Segment { sections: std::mem::take(&mut buf) });
            buf_chars = 0;
        }
        buf.push(sec.clone());
        buf_chars += chars;
    }
    if !buf.is_empty() {
        out.push(Segment { sections: buf });
    }
    out
}
```

- [ ] **Step 4: `mod.rs` 注册**

`premium/mod.rs` 加 `pub mod segment;`

- [ ] **Step 5: 运行测试确认通过**

Run: `cd server && cargo test --lib premium::segment`
Expected: 3 个测试 PASS。

- [ ] **Step 6: Commit**

```bash
cd server && git add src/modules/translation/premium/segment.rs src/modules/translation/premium/mod.rs
git commit -m "feat(premium): add split_into_segments helper with tests"
```

---

## Task 4: QaAgent typed `check`（TDD）

**Files:**
- Modify: `server/src/modules/translation/premium/agents.rs`

- [ ] **Step 1: 写失败测试**（在 `agents.rs` 末尾）

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::translation::premium::types::*;

    fn seg_with(ids: &[&str]) -> Segment {
        Segment {
            sections: ids
                .iter()
                .enumerate()
                .map(|(i, id)| (i, id.to_string(), format!("原文{}", id)))
                .collect(),
        }
    }

    #[test]
    fn qa_passes_when_all_ids_present() {
        let seg = seg_with(&["s0", "s1"]);
        let out = TranslationOutput {
            sections: vec![
                TranslatedSection { id: "s0".into(), translation: "译文0".into() },
                TranslatedSection { id: "s1".into(), translation: "译文1".into() },
            ],
        };
        let report = QaAgent.check(&seg, &out);
        assert!(report.passed);
    }

    #[test]
    fn qa_fails_on_missing_id() {
        let seg = seg_with(&["s0", "s1"]);
        let out = TranslationOutput {
            sections: vec![
                TranslatedSection { id: "s0".into(), translation: "译文0".into() },
            ],
        };
        let report = QaAgent.check(&seg, &out);
        assert!(!report.passed);
        assert!(report.issues.iter().any(|i| matches!(i.kind, QaIssueKind::IdMismatch)));
    }

    #[test]
    fn qa_fails_on_extra_id() {
        let seg = seg_with(&["s0"]);
        let out = TranslationOutput {
            sections: vec![
                TranslatedSection { id: "s0".into(), translation: "译文0".into() },
                TranslatedSection { id: "s9".into(), translation: "extra".into() },
            ],
        };
        let report = QaAgent.check(&seg, &out);
        assert!(!report.passed);
    }

    #[test]
    fn qa_fails_on_length_ratio_too_short() {
        let seg = seg_with(&["s0"]); // 原文 ~3 字符
        let out = TranslationOutput {
            sections: vec![TranslatedSection { id: "s0".into(), translation: "x".into() }], // 译文 1 字符，比例 <0.3
        };
        let report = QaAgent.check(&seg, &out);
        assert!(!report.passed);
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd server && cargo test --lib premium::agents::tests`
Expected: 编译失败（`QaAgent.check` 未定义）。

- [ ] **Step 3: 实现 `QaAgent::check`**

在 `agents.rs` 顶部 import 后，把 `QaAgent` 的 impl 改为（删 trait impl，加 typed 方法）：

```rust
use crate::modules::translation::premium::types::{
    QaIssue, QaIssueKind, QaReport, Segment, TranslationOutput,
};

/// QA 检查 agent：纯程序检查（无 LLM）
pub struct QaAgent;

impl QaAgent {
    pub fn check(&self, segment: &Segment, output: &TranslationOutput) -> QaReport {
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
            if ratio < 0.3 || ratio > 3.0 {
                issues.push(QaIssue {
                    kind: QaIssueKind::LengthRatio,
                    detail: format!("译文/原文 = {:.2}（orig={}, trans={}）", ratio, orig_chars, trans_chars),
                });
            }
        }

        if issues.is_empty() {
            QaReport::pass()
        } else {
            QaReport::fail(issues)
        }
    }
}
```

> 注：删掉 `impl TranslationAgent for QaAgent`（trait impl，typed 方法替代）。术语命中/引号配对检查可后续加（先 id+长度够 MVP）。

- [ ] **Step 4: 运行测试确认通过**

Run: `cd server && cargo test --lib premium::agents::tests`
Expected: 4 个测试 PASS。

- [ ] **Step 5: 编译（其他 agent 可能因删 trait impl 报错）**

Run: `cd server && cargo build 2>&1 | grep error`
Expected: 若 QaAgent 的 trait impl 删除后无其他引用，成功。若 warning（unused），忽略。

- [ ] **Step 6: Commit**

```bash
cd server && git add src/modules/translation/premium/agents.rs
git commit -m "feat(premium): QaAgent typed check (id + length ratio)"
```

---

## Task 5: ContextBuilder 实现 `build_book_prefix` / `build_chapter_prefix`

**Files:**
- Modify: `server/src/modules/translation/premium/context.rs`

- [ ] **Step 1: 实现 `build_book_prefix`**

把 `context.rs` 的 `build_book_prefix`（todo!）替换为：

```rust
    /// 层1：全书稳定前缀 —— bootstrap_data_json + glossary_entries(novel scope, approved)
    pub async fn build_book_prefix(&self, novel_id: &str) -> AppResult<String> {
        use crate::entities::{novels, glossary_entries};
        use sea_orm::{EntityTrait, ColumnTrait, QueryFilter};

        let novel = novels::Entity::find_by_id(novel_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| crate::error::AppError::NotFound("novel not found".into()))?;
        let bootstrap_json = novel.bootstrap_data_json.unwrap_or_default();

        let entries = glossary_entries::Entity::find()
            .filter(glossary_entries::Column::ScopeId.eq(novel_id))
            .filter(glossary_entries::Column::Status.eq("approved"))
            .all(&self.db)
            .await?;

        let glossary_text = entries
            .iter()
            .map(|e| {
                let term = e.source_term.clone().unwrap_or_default();
                let target = e.target_term.clone().unwrap_or_default();
                format!("{} → {}", term, target)
            })
            .collect::<Vec<_>>()
            .join("\n");

        Ok(format!(
            "Bootstrap analysis:\n{}\n\nGlossary:\n{}",
            bootstrap_json, glossary_text
        ))
    }
```

> 注：`novels.bootstrap_data_json` 是 `Option<String>`（整体 BootstrapState JSON）。直接塞 prompt（LLM 读 JSON）。glossary 用 source→target 列表。

- [ ] **Step 2: 实现 `build_chapter_prefix`**

替换 `build_chapter_prefix`（todo!）为：

```rust
    /// 层2：章节稳定前缀 —— chapters.summary
    pub async fn build_chapter_prefix(&self, chapter_id: &str) -> AppResult<String> {
        use crate::entities::chapters;
        use sea_orm::EntityTrait;
        let chapter = chapters::Entity::find_by_id(chapter_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| crate::error::AppError::NotFound("chapter not found".into()))?;
        Ok(chapter.summary.unwrap_or_default())
    }
```

> `build_section_context` / `build_repair_context` 暂不改（本流程用 segment 自带原文 + repair 在 translator 内带 QA 反馈）。

- [ ] **Step 3: 编译验证**

Run: `cd server && cargo build 2>&1 | grep error`
Expected: 成功（注意 entities 字段名，若 `source_term`/`target_term`/`summary`/`bootstrap_data_json` 名不对，用 `cargo build` 报错提示的 entity 字段名）。

- [ ] **Step 4: Commit**

```bash
cd server && git add src/modules/translation/premium/context.rs
git commit -m "feat(premium): ContextBuilder build_book/chapter_prefix"
```

---

## Task 6: TranslatorAgent typed `translate`

**Files:**
- Modify: `server/src/modules/translation/premium/agents.rs`

- [ ] **Step 1: TranslatorAgent 加字段 + new**

把 `agents.rs` 的 `pub struct TranslatorAgent;` 改为：

```rust
use std::sync::Arc;
use crate::config::Config;
use crate::modules::translation::llm_client::{LlmClient, LlmMessage, LlmRequest};

/// section 翻译 agent：调 LLM（response_format strict，per-section id 对齐）
pub struct TranslatorAgent {
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
    schema: serde_json::Value, // TranslationOutput 的 JSON Schema，启动时缓存
}

impl TranslatorAgent {
    pub fn new(llm_client: Arc<LlmClient>, config: Arc<Config>) -> Self {
        let schema = serde_json::to_value(schemars::schema_for!(
            crate::modules::translation::premium::types::TranslationOutput
        ))
        .expect("TranslationOutput schema serialization failed");
        Self { llm_client, config, schema }
    }
}
```

- [ ] **Step 2: 实现 `translate` typed 方法**

在 `impl TranslatorAgent` 内加：

```rust
    /// 翻译一个 segment。返回 per-section 译文（id 对齐）。
    /// `book_prefix` / `chapter_prefix` 来自 ContextBuilder；`left_context` 是左邻已译（可选衔接）。
    pub async fn translate(
        &self,
        segment: &Segment,
        book_prefix: &str,
        chapter_prefix: &str,
        left_context: Option<&str>,
        qa_feedback: Option<&str>, // repair 时传 QA 报告
    ) -> anyhow::Result<TranslationOutput> {
        let target_lang = &self.config.translation_target_language;
        let system = format!(
            "You are a literary translator. Target language: {target_lang}.\n\
             Translate each section, keeping the section ids and order. Output per-section JSON.\n\n\
             {book_prefix}\n\nChapter summary: {chapter_prefix}\n\n\
             Output ONLY a JSON object: {{\"sections\":[{{\"id\":...,\"translation\":...}}]}} matching input section ids."
        );
        let mut user = format!("{}\n", segment.original_text_marked());
        if let Some(lc) = left_context {
            user.push_str(&format!("\nPrevious section's translation (for continuity):\n{}\n", lc));
        }
        if let Some(fb) = qa_feedback {
            user.push_str(&format!("\nYour previous output failed QA:\n{}\nFix and re-output.\n", fb));
        }

        let mut history: Vec<LlmMessage> = vec![LlmMessage::user(user)];
        let request = LlmRequest {
            history: &mut history,
            system: &system,
            fallback_system: None,       // strict 失败直接 Err（不降级，靠上层 repair）
            schema: Some(&self.schema),
            extra_param_overlay: None,
        };
        let raw = self.llm_client.complete(request).await?;
        let out: TranslationOutput = serde_json::from_str(&raw)
            .map_err(|e| anyhow::anyhow!("parse TranslationOutput failed: {} | raw: {}", e, &raw[..raw.len().min(300)]))?;
        Ok(out)
    }
}
```

- [ ] **Step 3: 删 TranslatorAgent 的 trait impl**

删除 `impl TranslationAgent for TranslatorAgent { ... }`（typed 方法替代）。

- [ ] **Step 4: 编译验证**

Run: `cd server && cargo build 2>&1 | grep error`
Expected: 成功（可能 `anyhow` 要 import：在 agents.rs 顶部确保可用，或用 `crate::error::AppError`）。

- [ ] **Step 5: Commit**

```bash
cd server && git add src/modules/translation/premium/agents.rs
git commit -m "feat(premium): TranslatorAgent typed translate (strict, id-aligned)"
```

---

## Task 7: RepairAgent typed `repair`

**Files:**
- Modify: `server/src/modules/translation/premium/agents.rs`

- [ ] **Step 1: RepairAgent 加字段 + new + typed 方法**

替换 `pub struct RepairAgent;` 及其 trait impl 为：

```rust
/// 修复 agent：带 QA 报告重译（复用 translator）
pub struct RepairAgent {
    translator: Arc<TranslatorAgent>,
}

impl RepairAgent {
    pub fn new(translator: Arc<TranslatorAgent>) -> Self {
        Self { translator }
    }

    /// 用 QA 报告作为反馈，重新翻译 segment
    pub async fn repair(
        &self,
        segment: &Segment,
        book_prefix: &str,
        chapter_prefix: &str,
        left_context: Option<&str>,
        qa_report: &QaReport,
    ) -> anyhow::Result<TranslationOutput> {
        let feedback = qa_report.to_feedback();
        self.translator
            .translate(segment, book_prefix, chapter_prefix, left_context, Some(&feedback))
            .await
    }
}
```

- [ ] **Step 2: 编译验证**

Run: `cd server && cargo build 2>&1 | grep error`
Expected: 成功。

- [ ] **Step 3: Commit**

```bash
cd server && git add src/modules/translation/premium/agents.rs
git commit -m "feat(premium): RepairAgent typed repair (reuses translator + QA feedback)"
```

---

## Task 8: Orchestrator `run_chapter_loop` + `translate_chapter`

**Files:**
- Modify: `server/src/modules/translation/premium/orchestrator.rs`

- [ ] **Step 1: Orchestrator 加字段 + new**

替换整个 `orchestrator.rs` 为：

```rust
use std::sync::Arc;
use crate::config::Config;
use crate::entities::chapters as OrmChapter;
use crate::error::AppResult;
use crate::modules::translation::llm_client::LlmClient;
use crate::modules::translation::premium::agents::{QaAgent, RepairAgent, TranslatorAgent};
use crate::modules::translation::premium::context::ContextBuilder;
use crate::modules::translation::premium::segment::split_into_segments;
use crate::modules::translation::premium::types::{Segment, TranslationOutput};
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, Set};
use sea_orm::ActiveModelTrait;

const MAX_REPAIR_ROUNDS: usize = 2;

/// 逐章编排器
pub struct Orchestrator {
    db: DatabaseConnection,
    translator: Arc<TranslatorAgent>,
    qa: QaAgent,
    repair: Arc<RepairAgent>,
    context: ContextBuilder,
    config: Arc<Config>,
}

impl Orchestrator {
    pub fn new(db: DatabaseConnection, llm_client: Arc<LlmClient>, config: Arc<Config>) -> Self {
        let translator = Arc::new(TranslatorAgent::new(Arc::clone(&llm_client), Arc::clone(&config)));
        let repair = Arc::new(RepairAgent::new(Arc::clone(&translator)));
        Self {
            db,
            translator,
            qa: QaAgent,
            repair,
            context: ContextBuilder::new(db.clone()),
            config,
        }
    }

    pub async fn run_chapter_loop(&self, novel_id: &str) -> AppResult<()> {
        let chapters = self.load_chapters_in_order(novel_id).await?;
        for chapter in chapters {
            if let Err(e) = self.translate_chapter(&chapter.id).await {
                tracing::warn!(chapter_id = %chapter.id, error = %e, "translate_chapter failed, skipping");
            }
        }
        Ok(())
    }

    /// 翻译一章：segment 循环 → translator/qa/repair → 拼接存 chapters.translation_text
    async fn translate_chapter(&self, chapter_id: &str) -> AppResult<()> {
        use crate::entities::chapter_sections;
        // 查 chapter 拿 novel_id（build_book_prefix 需要 novel_id）
        let chapter = OrmChapter::Entity::find_by_id(chapter_id).one(&self.db).await?
            .ok_or_else(|| crate::error::AppError::NotFound("chapter".into()))?;
        let novel_id = chapter.novel_id.clone();

        // 标记 translating
        self.set_chapter_status(chapter_id, "translating").await?;

        let book_prefix = self.context.build_book_prefix(&novel_id).await?;
        let chapter_prefix = self.context.build_chapter_prefix(chapter_id).await?;

        // 加载章节 sections（按 idx 序）
        let sections: Vec<chapter_sections::Model> = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(chapter_id))
            .order_by_asc(chapter_sections::Column::Idx)
            .all(&self.db)
            .await?;
        let seg_input: Vec<(usize, String, String)> = sections
            .iter()
            .map(|s| (s.idx as usize, s.id.clone(), s.source_text.clone()))
            .collect();

        let target = self.config.active_provider().translation_segment_size;
        let segments = split_into_segments(&seg_input, target);

        // 收集所有 section 译文（idx, 译文），按 idx 排序拼接
        let mut collected: Vec<(usize, String)> = Vec::new();
        let mut left_context: Option<String> = None;
        let mut chapter_failed = false;

        for segment in &segments {
            let mut out = match self.translator
                .translate(segment, &book_prefix, &chapter_prefix, left_context.as_deref(), None)
                .await
            {
                Ok(o) => o,
                Err(e) => {
                    tracing::warn!(error = %e, "translate segment failed");
                    chapter_failed = true;
                    break;
                }
            };

            // QA + Repair 循环
            for _round in 0..MAX_REPAIR_ROUNDS {
                let report = self.qa.check(segment, &out);
                if report.passed {
                    break;
                }
                tracing::warn!(issues = ?report.issues, "QA failed, repairing");
                out = match self.repair
                    .repair(segment, &book_prefix, &chapter_prefix, left_context.as_deref(), &report)
                    .await
                {
                    Ok(o) => o,
                    Err(e) => {
                        tracing::warn!(error = %e, "repair failed");
                        break;
                    }
                };
            }

            // 收集（最后一个 out 的 per-section）
            for (i, id) in segment.sections.iter().enumerate() {
                if let Some(ts) = out.sections.iter().find(|s| s.id == id.1) {
                    collected.push((id.0, ts.translation.clone()));
                }
            }
            // 更新左邻（最后一个 section 译文）
            left_context = out.sections.last().map(|s| s.translation.clone());
        }

        // 拼接成整章（按 idx 排序）
        collected.sort_by_key(|(idx, _)| *idx);
        let chapter_text = collected.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("\n\n");

        let status = if chapter_failed { "qa_failed" } else { "translated" };
        self.commit_chapter(chapter_id, &chapter_text, status).await?;
        Ok(())
    }

    async fn set_chapter_status(&self, chapter_id: &str, status: &str) -> AppResult<()> {
        let model = OrmChapter::Entity::find_by_id(chapter_id).one(&self.db).await?
            .ok_or_else(|| crate::error::AppError::NotFound("chapter".into()))?;
        let mut am: OrmChapter::ActiveModel = model.into();
        am.translation_status = Set(status.to_string());
        am.update(&self.db).await?;
        Ok(())
    }

    async fn commit_chapter(&self, chapter_id: &str, text: &str, status: &str) -> AppResult<()> {
        let model = OrmChapter::Entity::find_by_id(chapter_id).one(&self.db).await?
            .ok_or_else(|| crate::error::AppError::NotFound("chapter".into()))?;
        let mut am: OrmChapter::ActiveModel = model.into();
        am.translation_text = Set(text.to_string());
        am.translation_status = Set(status.to_string());
        am.update(&self.db).await?;
        Ok(())
    }

    async fn load_chapters_in_order(&self, novel_id: &str) -> AppResult<Vec<OrmChapter::Model>> {
        let chapters = OrmChapter::Entity::find()
            .filter(OrmChapter::Column::NovelId.eq(novel_id))
            .order_by_asc(OrmChapter::Column::Idx)  // 修正：Idx 不是 Id
            .all(&self.db)
            .await?;
        Ok(chapters)
    }
}
```

> 注：`build_book_prefix_by_chapter` 需要从 chapter_id 反查 novel_id —— ContextBuilder 要加一个辅助方法（或 orchestrator 先查 chapter 拿 novel_id 再调 build_book_prefix(novel_id)）。实现时按实际调整（最简：translate_chapter 开头查 chapter.novel_id）。

- [ ] **Step 2: 编译验证**

Run: `cd server && cargo build 2>&1 | grep error`
Expected: 可能有 entity 字段名/方法名问题，按报错修（如 `translation_status`/`translation_text` 字段、`ActiveModel` 用法、`config.active_provider()` 实际方法名）。修到编译成功。

- [ ] **Step 3: Commit**

```bash
cd server && git add src/modules/translation/premium/orchestrator.rs
git commit -m "feat(premium): Orchestrator run_chapter_loop + translate_chapter"
```

---

## Task 9: PremiumPipeline::run 接入 orchestrator + 全量验证

**Files:**
- Modify: `server/src/modules/translation/premium/mod.rs`

- [ ] **Step 1: `run` 接入 orchestrator**

把 `premium/mod.rs` 的 `run` 方法（注释掉 orchestrator 的）改为：

```rust
    pub async fn run(&self, novel_id: &str) -> AppResult<()> {
        self.bootstrap(novel_id).await?;
        let orch = orchestrator::Orchestrator::new(
            self.db.clone(),
            Arc::clone(&self.llm_client),
            Arc::clone(&self.config),
        );
        orch.run_chapter_loop(novel_id).await?;
        Ok(())
    }
```

- [ ] **Step 2: 全量编译 + 测试**

Run: `cd server && cargo build 2>&1 | tail -3`
Expected: 编译成功。

Run: `cd server && cargo test 2>&1 | grep "test result:"`
Expected: segment tests (3) + qa tests (4) + 既有测试全过。

- [ ] **Step 3: Commit**

```bash
cd server && git add src/modules/translation/premium/mod.rs
git commit -m "feat(premium): PremiumPipeline::run invokes orchestrator after bootstrap"
```

---

## 测试策略说明

- **已单测（TDD）**：`split_into_segments`（3 测）、`QaAgent::check`（4 测）。纯函数/纯逻辑。
- **未单测（需 LLM/db）**：TranslatorAgent（LLM）、RepairAgent（LLM）、Orchestrator（编排 + db）、ContextBuilder（db）、PremiumPipeline（端到端）。
- **端到端手动验证**：`cargo run` 后跑 PremiumPipeline.run（bootstrap 已跑过的 novel），观察：segment 翻译、strict 输出、QA/repair、章译文拼接、`chapters.translation_text`/`translation_status` 写入。
