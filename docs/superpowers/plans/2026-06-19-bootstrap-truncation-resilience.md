# Bootstrap Truncation Resilience Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 bootstrap 流水线对 LLM 输出截断具备韧性（Phase 1：length-continue 续写恢复），并彻底解决输出随状态线性增长的问题（Phase 2：切换到增量 Patch 输出）。

**Architecture:**
Phase 1 在 provider 层捕获 `finish_reason: "length"`，向上返回 `LlmCompletion { text, truncated }`；在 `BootStrapAgent::run_segment` 里新增续写循环，拼接 partial 文本后再解析。Phase 2 新增 `BootstrapPatch` struct 及 `apply_patch` 函数，修改 prompt 要求 LLM 只输出增量，彻底解耦输出大小与累积状态大小。两个 Phase 独立可测试，Phase 1 完成后即可单独验证。

**Tech Stack:** Rust, serde_json, anyhow, tracing；现有 `openai_chat.rs` / `llm_client.rs` / `bootstrap_agent.rs`

---

## Phase 1：截断续写恢复（length-continue）

### Task 1：provider 层暴露 `finish_reason`

**Files:**
- Modify: `server/src/modules/translation/providers/openai_chat.rs`
- Modify: `server/src/modules/translation/providers/mod.rs`
- Modify: `server/src/modules/translation/llm_client.rs`

- [ ] **Step 1: 在 `openai_chat.rs` 的 `ChatChoice` 中增加 `finish_reason` 字段**

```rust
// server/src/modules/translation/providers/openai_chat.rs

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessage,
    #[serde(default)]
    finish_reason: Option<String>, // "stop" | "length" | "content_filter" | null
}
```

- [ ] **Step 2: 在 `providers/mod.rs` 中新增 `LlmCompletion` 结构体，修改 `LlmProvider::complete` 签名**

```rust
// server/src/modules/translation/providers/mod.rs

/// LLM 单次调用的完整返回结果
pub struct LlmCompletion {
    pub text: String,
    /// true 表示 finish_reason == "length"，响应被截断，内容可能不完整
    pub truncated: bool,
}

pub enum LlmProvider {
    OpenAIChat(openai_chat::OpenAIChatProvider),
    OpenAIResponses(openai_responses::OpenAIResponsesProvider),
}

impl LlmProvider {
    pub async fn complete(&self, messages: &Vec<LlmMessage>) -> Result<LlmCompletion> {
        match self {
            LlmProvider::OpenAIChat(p) => p.complete(messages).await,
            LlmProvider::OpenAIResponses(_) => todo!("未实现resonses接口的provider"),
        }
    }
    // build() 不变
}
```

- [ ] **Step 3: 修改 `openai_chat.rs` 中 `OpenAIChatProvider::complete` 返回 `LlmCompletion`**

将原来的 `Result<String>` 改为 `Result<LlmCompletion>`，并从 `ChatChoice.finish_reason` 推断 `truncated`：

```rust
// server/src/modules/translation/providers/openai_chat.rs

use super::{LlmCompletion, Usage};  // 新增 LlmCompletion

impl OpenAIChatProvider {
    pub async fn complete(
        &self,
        messages: &Vec<LlmMessage>,
    ) -> Result<LlmCompletion> {
        // ... 保持原有请求构建逻辑不变 ...

        let chat_resp: ChatResponse = serde_json::from_str(&resp_body).map_err(|e| {
            let preview = &resp_body[..resp_body.floor_char_boundary(resp_body.len().min(500))];
            tracing::error!(error = %e, body_preview = %preview, "LLM chat response parse failed");
            anyhow!("failed to parse OpenAI response: {} | body: {}", e, preview)
        })?;

        let choice = chat_resp.choices.first();
        let text = choice.map(|c| c.message.content.clone()).unwrap_or_default();
        let truncated = choice
            .and_then(|c| c.finish_reason.as_deref())
            .map(|r| r == "length")
            .unwrap_or(false);

        if truncated {
            tracing::warn!(
                model = %self.req_config.model_id,
                text_chars = text.chars().count(),
                "LLM response truncated (finish_reason=length)"
            );
        }

        tracing::debug!(
            model = %self.req_config.model_id,
            result_chars = text.chars().count(),
            truncated,
            prompt_tokens = chat_resp.usage.prompt_tokens,
            completion_tokens = chat_resp.usage.completion_tokens,
            total_tokens = chat_resp.usage.total_tokens,
            cached_tokens = chat_resp.usage.prompt_tokens_details.cached_tokens,
            reasoning_tokens = chat_resp.usage.completion_tokens_details.reasoning_tokens,
            "LLM chat response received"
        );
        tracing::trace!(text_preview = %&text[..text.floor_char_boundary(text.len())], "LLM chat response text");

        Ok(LlmCompletion { text, truncated })
    }
}
```

- [ ] **Step 4: 修改 `llm_client.rs` 中 `LlmClient::complete` 返回 `LlmCompletion`**

```rust
// server/src/modules/translation/llm_client.rs

use super::providers::{LlmCompletion, LlmProvider};  // 新增 LlmCompletion

impl LlmClient {
    /// 发送请求到 LLM，自动处理限流和网络重试（不处理截断，由调用方处理）
    pub async fn complete(&self, messages: &Vec<LlmMessage>) -> Result<LlmCompletion> {
        let mut attempts = 0u32;
        let mut delay = std::time::Duration::from_secs(1);

        loop {
            let _permit = match &self.limiter {
                Some(lim) => Some(lim.acquire().await),
                None => None,
            };
            match self.provider.complete(messages).await {
                Ok(completion) => return Ok(completion),
                Err(e) => {
                    attempts += 1;
                    if attempts >= self.max_retries {
                        return Err(e);
                    }
                    tracing::warn!(
                        attempt = attempts,
                        error = %e,
                        delay_ms = delay.as_millis(),
                        "LLM request failed, retrying"
                    );
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                }
            }
        }
    }
}
```

- [ ] **Step 5: 编译验证**

```bash
cd server && cargo check 2>&1 | grep -E "^error" | head -20
```

预期：看到若干 `LlmCompletion` 字段相关编译错误，这是正常的，下一个 Task 修复调用方。

---

### Task 2：修复 `bootstrap_agent.rs` 调用方，加入续写循环

**Files:**
- Modify: `server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs`

**背景知识：**
- `run_segment` 里的 `llm_history` 是一个对话历史，LLM 每次 complete 后把 partial 作为 `assistant` 消息追加，再追加一条 `user` 消息要求续写，LLM 就会从断点继续输出。
- 续写后的文本与之前的 partial 直接字符串拼接（`accumulated.push_str(&completion.text)`），最终拼好的字符串才交给 `parse_state`。
- 为防止 LLM 不收口导致无限续写，设置 `MAX_CONTINUATION_CHARS = 60_000` 上限。

- [ ] **Step 1: 在文件顶部加常量**

```rust
// server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs

const MAX_RETRIES: usize = 5;
const MAX_CONTINUATION_CHARS: usize = 60_000; // 续写安全上限
```

- [ ] **Step 2: 新增 `complete_with_continuation` 辅助函数**

放在 `impl BootStrapAgent` 内，调用 `llm_client.complete()` 并处理续写逻辑：

```rust
// server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs

impl BootStrapAgent {
    /// 调用 LLM，若 finish_reason=length 则自动续写，返回完整拼接文本。
    /// history 参数会被本函数追加续写消息（调用方的 llm_history 不受影响，
    /// 传入前应已包含 system + user，续写轮次的 assistant/user 消息在内部管理）。
    async fn complete_with_continuation(
        &self,
        history: &[crate::modules::translation::llm_client::LlmMessage],
    ) -> anyhow::Result<String> {
        use crate::modules::translation::llm_client::LlmMessage;

        let mut working_history: Vec<LlmMessage> = history.to_vec();
        let mut accumulated = String::new();

        loop {
            let completion = self.llm_client.complete(&working_history).await?;
            accumulated.push_str(&completion.text);

            if !completion.truncated {
                break; // finish_reason == "stop"，正常结束
            }

            if accumulated.chars().count() > MAX_CONTINUATION_CHARS {
                anyhow::bail!(
                    "bootstrap: accumulated response exceeded {} chars, likely infinite continuation",
                    MAX_CONTINUATION_CHARS
                );
            }

            tracing::warn!(
                accumulated_chars = accumulated.chars().count(),
                "bootstrap: LLM response truncated (finish_reason=length), requesting continuation"
            );

            // 把 partial 作为 assistant 轮次加入，追加续写请求
            working_history.push(LlmMessage::assistant(completion.text));
            working_history.push(LlmMessage::user(
                "Your response was cut off due to output length limit. \
                 Continue outputting the JSON from exactly where you left off. \
                 Do NOT restart from the beginning. Do NOT repeat what you already wrote.",
            ));
        }

        Ok(accumulated)
    }
    // ...
}
```

- [ ] **Step 3: 修改 `run_segment` 使用 `complete_with_continuation`**

将原来的 `self.llm_client.complete(&llm_history).await?` 替换为新函数，其余逻辑不变：

```rust
// run_segment 内部，原第 253 行附近

// 旧：
// let raw = self.llm_client.complete(&llm_history).await?;
// 新：
let raw = self.complete_with_continuation(&llm_history).await?;
```

- [ ] **Step 4: 编译验证，确认无错误**

```bash
cd server && cargo check 2>&1 | grep -E "^error" | head -20
```

预期：零 error。

- [ ] **Step 5: 编译 example 验证**

```bash
cd server && cargo build --example premium 2>&1 | grep -E "^error" | head -20
```

预期：零 error，仅有 warning（unused 等）。

- [ ] **Step 6: 提交**

```bash
cd server && git add src/modules/translation/providers/openai_chat.rs \
  src/modules/translation/providers/mod.rs \
  src/modules/translation/llm_client.rs \
  src/modules/translation/premium/bootstrap/bootstrap_agent.rs
git commit -m "feat(bootstrap): add length-continue truncation recovery

- provider 层捕获 finish_reason=length，暴露 LlmCompletion { text, truncated }
- BootStrapAgent::complete_with_continuation 自动续写，上限 60k 字符
- run_segment 使用 complete_with_continuation，透明处理截断
- 对调用方（parse_state / retry 循环）无影响"
```

---

## Phase 2：切换到增量 Patch 输出

### Task 3：定义 `BootstrapPatch` 及 `apply_patch`

**Files:**
- Modify: `server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs`

**背景知识：**
- `BootstrapPatch` 是 LLM 单次输出的增量变更，每个字段都是 `Option<T>` 或 `Vec<T>`（默认空）。
- 标量字段 `Option<String>` → `None` 表示"本段无变化不要覆盖"，`Some("")` 可以主动清空（几乎不会用到）。
- 列表字段：`upsert_*` 按唯一 key 做 insert-or-replace，`remove_*` 按 key 删除。
- `apply_patch` 是纯函数，在 Rust 侧把 patch 合并到现有 `BootstrapState`。
- `segment_summary` 只描述本段发生的事，Rust 侧 append 到 `chapter_summary`，用 `" | "` 分隔。

- [ ] **Step 1: 在 `bootstrap_agent.rs` 中新增 `BootstrapPatch` struct**

放在 `BootstrapState` 定义之后：

```rust
// server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs

/// LLM 每次只输出本段产生的增量变更。
/// 输出大小与本段内容相关，与累积状态大小无关，彻底解决输出线性增长问题。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
pub struct BootstrapPatch {
    // 标量字段：None = 不变，Some(v) = 覆盖为 v
    /// Update only if evidence found in this section. Omit if unchanged.
    pub source_language: Option<String>,
    /// Update only if evidence found in this section. Omit if unchanged.
    pub genre: Option<String>,
    /// Update only if evidence found in this section. Omit if unchanged.
    pub tone: Option<String>,
    /// Update only if evidence found in this section. Omit if unchanged.
    pub narration: Option<String>,
    /// Update only if evidence found in this section. Omit if unchanged.
    pub worldbuilding: Option<String>,
    /// Update only if evidence found in this section. Omit if unchanged.
    pub style_notes: Option<String>,

    /// 1-2 sentences describing ONLY what happens in THIS section (not cumulative). Write in target_lang.
    /// Rust merges these into the cumulative chapter_summary.
    pub segment_summary: Option<String>,

    /// Characters that are NEW or need CORRECTION. Use name as unique key. Omit unchanged characters.
    #[serde(default)]
    pub upsert_characters: Vec<CharacterEntry>,

    /// Terminology that is NEW or needs CORRECTION. Use term as unique key. Omit unchanged terms.
    #[serde(default)]
    pub upsert_terminology: Vec<TerminologyEntry>,

    /// NEW open questions discovered in this section (appended, not overwritten).
    #[serde(default)]
    pub new_open_questions: Vec<String>,

    /// NEW motifs discovered in this section (appended, not overwritten).
    #[serde(default)]
    pub new_motifs: Vec<String>,

    /// Character names to DELETE (duplicate entries, wrong identifications). Use exact name as stored.
    #[serde(default)]
    pub remove_characters: Vec<String>,

    /// Terms to DELETE (duplicates, errors). Use exact term as stored.
    #[serde(default)]
    pub remove_terminology: Vec<String>,
}
```

- [ ] **Step 2: 新增 `apply_patch` 函数**

放在 `parse_state` 函数之后：

```rust
// server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs

/// 将 BootstrapPatch 增量合并到现有 BootstrapState。
pub fn apply_patch(state: &mut BootstrapState, patch: BootstrapPatch) {
    if let Some(v) = patch.source_language { state.source_language = v; }
    if let Some(v) = patch.genre          { state.genre = v; }
    if let Some(v) = patch.tone           { state.tone = v; }
    if let Some(v) = patch.narration      { state.narration = v; }
    if let Some(v) = patch.worldbuilding  { state.worldbuilding = v; }
    if let Some(v) = patch.style_notes    { state.style_notes = v; }

    if let Some(seg) = patch.segment_summary {
        if !state.chapter_summary.is_empty() {
            state.chapter_summary.push_str(" | ");
        }
        state.chapter_summary.push_str(&seg);
    }

    // 先删除，再 upsert（保证 remove 后能以新内容 re-add）
    state.characters.retain(|c| !patch.remove_characters.contains(&c.name));
    state.terminology.retain(|t| !patch.remove_terminology.contains(&t.term));

    for ch in patch.upsert_characters {
        if let Some(existing) = state.characters.iter_mut().find(|c| c.name == ch.name) {
            *existing = ch;
        } else if state.characters.len() < 20 {
            state.characters.push(ch);
        }
    }

    for t in patch.upsert_terminology {
        if let Some(existing) = state.terminology.iter_mut().find(|e| e.term == t.term) {
            *existing = t;
        } else if state.terminology.len() < 30 {
            state.terminology.push(t);
        }
    }

    state.open_questions.extend(patch.new_open_questions);
    state.motifs.extend(patch.new_motifs);
}
```

- [ ] **Step 3: 新增 `parse_patch` 函数**

放在 `parse_state` 函数之后（`apply_patch` 之前）：

```rust
// server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs

/// 从 LLM 返回文本解析 BootstrapPatch。
/// 防御逻辑与 parse_state 相同：拒绝 schema echo，字段缺失时走 serde default（全字段 Option/Vec）。
fn parse_patch(raw: &str) -> anyhow::Result<BootstrapPatch> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    let v: serde_json::Value = serde_json::from_str(stripped)
        .map_err(|e| anyhow::anyhow!("response is not valid JSON: {}", e))?;

    if let Some(obj) = v.as_object() {
        const SCHEMA_META_KEYS: &[&str] = &[
            "$schema", "$id", "$ref", "properties", "required", "additionalProperties",
        ];
        let echoed: Vec<&str> = SCHEMA_META_KEYS
            .iter()
            .copied()
            .filter(|k| obj.contains_key(*k))
            .collect();
        if !echoed.is_empty() {
            anyhow::bail!(
                "response looks like a JSON Schema echo (top-level {} detected); \
                 expected a BootstrapPatch instance with increment fields at top level",
                echoed.join(", ")
            );
        }
    }

    serde_json::from_value::<BootstrapPatch>(v)
        .map_err(|e| anyhow::anyhow!("BootstrapPatch schema mismatch: {}", e))
}
```

- [ ] **Step 4: 编译验证**

```bash
cd server && cargo check 2>&1 | grep -E "^error" | head -20
```

预期：零 error。

---

### Task 4：新增 Patch 模式的 system prompt 和 user prompt

**Files:**
- Modify: `server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs`

**背景知识：**
- 原有 `build_system_prompt` 要求 LLM 输出完整状态（"Merge, do not diff"）。
- 新 `build_patch_system_prompt` 要求 LLM 只输出本段的增量，禁止重复已有内容。
- `gen_user_text_for_patch` 与原 `gen_user_text` 类似，但把现有状态作为"context"发给 LLM，明确标注"do not re-output this"。
- 两套 prompt 函数并存，Task 5 中修改 `run_segment` 切换到 patch 版本。

- [ ] **Step 1: 新增 `build_patch_system_prompt`**

放在原 `build_system_prompt` 函数之后：

```rust
// server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs

fn build_patch_system_prompt(target_language: &str) -> String {
    let schema = schemars::schema_for!(BootstrapPatch);
    let schema_json =
        serde_json::to_string_pretty(&schema).expect("BootstrapPatch schema serialization failed");

    let example = r#"{
  "source_language": "Japanese",
  "upsert_characters": [
    {
      "name": "田坂瑠璃子",
      "role": "supporting",
      "traits": "甜品店店长，古城秋桜的继母，得知继女遭遇停学后立刻全力配合翻案。",
      "aliases": []
    }
  ],
  "upsert_terminology": [
    {
      "term": "マロニエ・シャン",
      "category": "location",
      "description": "老牌法式甜品店，连续三年排行首位后被竞争对手超过。"
    }
  ],
  "segment_summary": "小鳩与小佐内前往礼智中学，从生徒指导部取得假照片，确认照片系合成。",
  "new_open_questions": ["栃野是否参与了照片合成？"],
  "new_motifs": ["甜品店竞争与市井恶意"]
}"#;

    format!(
        r#"You are a literary analyst running an incremental analysis pipeline.
You will receive:
1. The CURRENT accumulated analysis state (JSON, read-only context).
2. A NEW section of text to analyze.

target_language: {target_lang}
Your task: analyze ONLY the new section and output a BootstrapPatch describing what changed.

# JSON Schema for BootstrapPatch (for reference only — do NOT echo this in your output)

{schema}

# Critical: output format

Output ONLY a JSON object whose TOP-LEVEL fields come from BootstrapPatch:
  source_language, genre, tone, narration, worldbuilding, style_notes,
  segment_summary, upsert_characters, upsert_terminology,
  new_open_questions, new_motifs, remove_characters, remove_terminology

FORBIDDEN top-level keys (schema metadata, NOT output fields):
  `$schema`, `title`, `description`, `type`, `properties`, `required`,
  `additionalProperties`, `$id`, `$ref`

DO NOT wrap your values inside a `properties` object.

# Patch semantics

- **Omit** any field not relevant to this section (all fields are optional in the patch).
- **upsert_characters**: include ONLY characters that are NEW or need CORRECTION this section.
  Do NOT repeat characters from the current state unless you are correcting them.
  Use exact `name` as the unique key for deduplication.
- **upsert_terminology**: include ONLY NEW or corrected terms. Use exact `term` as key.
- **remove_characters**: names to delete (e.g. duplicates, mis-identified entries).
- **remove_terminology**: terms to delete.
- **segment_summary**: 1-2 sentences describing ONLY what happens in THIS section.
  Do NOT summarize the entire story — Rust appends this to the cumulative summary.
- **new_open_questions / new_motifs**: only entries first observed in this section.
- Scalar fields (source_language, genre, etc.): include only if this section provides
  new/correcting evidence. Omit if unchanged.

When to use `remove_*` then re-add via `upsert_*`:
- Two entries refer to the same entity (duplicate names/terms) → remove the extra, keep one
- An entry's role/category was wrong and cannot be simply corrected in place

# Concrete example (illustrative format — replace with evidence from the actual section)

{example}

# Rules

- Be concise. This patch will be merged by Rust code; every unused token wastes context.
- Extract only what the text evidences. Do not fabricate.
- No markdown fences, no commentary outside the JSON object.
- If your previous response was rejected, check that you output a BootstrapPatch instance
  (flat top-level fields), NOT a JSON Schema echo."#,
        target_lang = target_language,
        schema = schema_json,
        example = example,
    )
}
```

- [ ] **Step 2: 新增 `gen_patch_user_text`**

放在原 `gen_user_text` 之后：

```rust
// server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs

fn gen_patch_user_text(state: &BootstrapState, segment_text: &str) -> anyhow::Result<String> {
    if state.source_language.is_empty()
        && state.characters.is_empty()
        && state.terminology.is_empty()
    {
        Ok(format!(
            "No previous analysis (first section).\n\nSection to analyze:\n\n{}",
            segment_text
        ))
    } else {
        Ok(format!(
            "Current accumulated state (READ-ONLY context — do NOT re-output this):\n\
             ```json\n{}\n```\n\n\
             New section to analyze (output a patch for THIS section only):\n\n{}",
            serde_json::to_string_pretty(state)?,
            segment_text
        ))
    }
}
```

- [ ] **Step 3: 编译验证**

```bash
cd server && cargo check 2>&1 | grep -E "^error" | head -20
```

预期：零 error。

---

### Task 5：修改 `run_segment` 切换到 Patch 模式

**Files:**
- Modify: `server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs`

**背景知识：**
- 原 `run_segment` 流程：调 LLM → `parse_state` → `*state = new_state`（全量覆盖）。
- 新流程：调 LLM → `parse_patch` → `apply_patch(state, patch)`（增量合并）。
- retry 错误反馈消息从 `"failed JSON validation"` 改为 `"failed BootstrapPatch validation"`，使 LLM 明确知道要输出 patch 而非完整状态。
- `complete_with_continuation`（Task 2 实现）继续使用，截断保护仍然有效。

- [ ] **Step 1: 完整替换 `run_segment` 方法**

```rust
// server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs

pub async fn run_segment(
    &mut self,
    chapter_idx: usize,
    segment_idx: usize,
    segment_text: &str,
    state: &mut BootstrapState,
) -> anyhow::Result<()> {
    tracing::debug!(
        chapter_idx,
        segment_idx,
        section_chars = segment_text.chars().count(),
        "bootstrap: processing section"
    );

    let user_content = gen_patch_user_text(state, segment_text)?;
    let system_prompt = build_patch_system_prompt(&self.config.translation_target_language);
    let mut llm_history = vec![
        LlmMessage::system(system_prompt),
        LlmMessage::user(user_content),
    ];

    let mut last_bad_json: Option<String> = None;
    let mut last_err: Option<String> = None;

    let mut attempt_count = 0;
    let mut err_msg_flag = false;
    while attempt_count < MAX_RETRIES {
        if let (Some(bad_json_str), Some(err)) = (last_bad_json, last_err) {
            llm_history.push(LlmMessage::assistant(bad_json_str));
            llm_history.push(LlmMessage::user(format!(
                "Your response failed BootstrapPatch validation: {}\n\
                 Output ONLY a valid BootstrapPatch JSON (incremental changes only). \
                 No markdown, no commentary. Do NOT output the full state.",
                err
            )));
            tracing::debug!(
                chapter_idx,
                segment_idx,
                attempt_count,
                "bootstrap: retrying section (patch mode)"
            );
        }

        let raw = self.complete_with_continuation(&llm_history).await?;

        tracing::debug!(
            chapter_idx,
            segment_idx,
            attempt_count,
            response_chars = raw.chars().count(),
            "bootstrap: LLM patch response received"
        );

        match parse_patch(&raw) {
            Ok(patch) => {
                tracing::debug!(
                    chapter_idx,
                    segment_idx,
                    upsert_characters = patch.upsert_characters.len(),
                    upsert_terminology = patch.upsert_terminology.len(),
                    remove_characters = patch.remove_characters.len(),
                    remove_terminology = patch.remove_terminology.len(),
                    "bootstrap: applying patch"
                );
                apply_patch(state, patch);
                return Ok(());
            }
            Err(e) => {
                tracing::warn!(
                    chapter_idx,
                    segment_idx,
                    attempt_count,
                    error = %e,
                    "bootstrap: patch parse failed"
                );
                if err_msg_flag {
                    llm_history.pop();
                    llm_history.pop();
                }
                err_msg_flag = true;
                last_bad_json = Some(raw);
                last_err = Some(e.to_string());
            }
        }
        attempt_count += 1;
    }

    anyhow::bail!(
        "bootstrap ch{} sec{} patch parse failed after {} retries: {}",
        chapter_idx,
        segment_idx,
        MAX_RETRIES,
        last_err.unwrap_or_default()
    )
}
```

- [ ] **Step 2: 编译验证，确认无 error**

```bash
cd server && cargo check 2>&1 | grep -E "^error" | head -20
```

预期：零 error。

- [ ] **Step 3: 编译 example 验证**

```bash
cd server && cargo build --example premium 2>&1 | grep -E "^error" | head -20
```

预期：零 error，仅有 warning。

- [ ] **Step 4: 提交**

```bash
cd server && git add src/modules/translation/premium/bootstrap/bootstrap_agent.rs
git commit -m "feat(bootstrap): switch to incremental patch output mode

- 新增 BootstrapPatch struct：所有字段 Option/Vec，LLM 只输出本段增量
- 新增 apply_patch：upsert by name/term + remove list，纯函数合并到 BootstrapState
- 新增 parse_patch：与 parse_state 相同的 schema-echo 防御 + serde 反序列化
- 新增 build_patch_system_prompt / gen_patch_user_text：要求 LLM 输出 BootstrapPatch
- run_segment 切换为 patch 模式，输出大小从 O(累积状态) 降为 O(本段内容)
- complete_with_continuation 截断保护继续有效"
```

---

## 自检

### Spec 覆盖

| 需求 | Task |
|------|------|
| 捕获 `finish_reason=length` | Task 1 |
| 续写循环（length-continue） | Task 2 |
| 增量输出（减少输出大小） | Task 3 |
| 减量操作（remove_characters/terminology） | Task 3 |
| Patch prompt | Task 4 |
| 切换 `run_segment` | Task 5 |

### 类型一致性

| 类型/函数 | 定义位置 | 使用位置 |
|---------|---------|---------|
| `LlmCompletion { text, truncated }` | Task 1 `providers/mod.rs` | Task 1 `openai_chat.rs`, `llm_client.rs`；Task 2 `bootstrap_agent.rs` |
| `complete_with_continuation` | Task 2 `bootstrap_agent.rs` | Task 5 `run_segment` |
| `BootstrapPatch` | Task 3 `bootstrap_agent.rs` | Task 3 `parse_patch`，Task 3 `apply_patch`，Task 5 `run_segment` |
| `parse_patch` | Task 3 | Task 5 |
| `apply_patch` | Task 3 | Task 5 |
| `build_patch_system_prompt` | Task 4 | Task 5 |
| `gen_patch_user_text` | Task 4 | Task 5 |

### Placeholder 扫描

- 无 TBD / TODO / "implement later"
- 所有代码块均完整
- 所有命令均含预期输出

---

计划已保存到 `docs/superpowers/plans/2026-06-19-bootstrap-truncation-resilience.md`。

**两种执行方式：**

**1. Subagent-Driven（推荐）**：本小姐逐 Task 派发独立 agent，每个 Task 完成后审查，迭代快

**2. Inline Execution**：在本 session 里用 executing-plans skill 顺序执行，带 checkpoint 审查

笨蛋你选哪种？(￣▽￣)ゞ
