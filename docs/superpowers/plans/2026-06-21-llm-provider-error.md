# LLM Provider 错误类型与续写下沉重构 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用自定义 `LlmProviderError` 取代 provider 链路的 `anyhow::Error`，干掉 `LlmCompletion` 结构体，将截断续写职责从 `bootstrap_agent` 下沉到 `LlmClient`，并在 `LlmClient` 落地基于错误类型的智能重试。

**Architecture:** provider 层（`openai_chat` / `LlmProvider`）抛出结构化 `LlmProviderError`，截断走 `AbnormalFinish(Length)`；`LlmClient::complete` 升级为「限流 + 续写 + 智能重试」三合一，内部消化截断，对外只吐完整 `String`；`bootstrap_agent` 删除自管的续写方法，直接消费完整文本。

**Tech Stack:** Rust, thiserror 2, reqwest, serde_json, tokio, tracing。

**Spec:** `docs/superpowers/specs/2026-06-21-llm-provider-error-design.md`

---

## ⚠️ 编译耦合说明（必读）

本重构是**类型替换**，贯穿 4 文件全链路。`LlmCompletion` 被 `openai_chat`（构造）/ `mod.rs`（`LlmProvider::complete` 返回）/ `llm_client`（`use` + `LlmClient::complete` 返回）三处引用，删除它必须三处同改，否则编译失败。

因此：
- **Task 1**（类型定义）可独立编译 + 测试，单独 commit。
- **Task 2** 的 4 个子步骤（openai_chat → mod.rs → llm_client → bootstrap）构成**一个原子编译单元**，中间状态不可编译。`cargo build` 验证与 commit 在 Task 2 全部子步骤完成后进行。不要在中间步骤单独 build 或 commit。

## 文件结构

| 文件 | 责任 | 本次操作 |
|------|------|---------|
| `server/src/modules/translation/providers/mod.rs` | `LlmProviderError` 类型族 + `is_retryable`；`LlmProvider` 分发枚举 | 重定义错误类型；删除 `LlmCompletion`；改 `LlmProvider::complete` 签名 |
| `server/src/modules/translation/providers/openai_chat.rs` | OpenAI Chat Completions 调用 | 改 `complete` 签名 + 错误映射 + `finish_reason` 匹配；删 truncated 布尔逻辑 |
| `server/src/modules/translation/llm_client.rs` | 统一客户端：限流 + 续写 + 重试 | `complete` 续写下沉重构；迁入 `MAX_CONTINUATION_CHARS` 与续写提示词 |
| `server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs` | bootstrap 分析 agent | 删 `complete_with_continuation`；`run_segment` 改直接调 `llm_client.complete` |

---

## Task 1: 定义 `LlmProviderError` 类型族 + `is_retryable` 单元测试

**Files:**
- Modify: `server/src/modules/translation/providers/mod.rs:43-49`（替换现有 `LlmProviderError` 雏形）
- Test: `server/src/modules/translation/providers/mod.rs`（文件末尾新增 `#[cfg(test)]` 模块）

> 本 Task 不动 `LlmCompletion` 与 `LlmProvider::complete` 签名，可独立编译测试。现有 `LlmProviderError { Truncated(String) }` 雏形当前未被任何代码使用，替换不影响编译。

- [ ] **Step 1: 写失败测试**

在 `server/src/modules/translation/providers/mod.rs` 文件**末尾**追加测试模块：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_retryable_http_status() {
        assert!(LlmProviderError::HttpStatus { status: 500, body: "srv".into() }.is_retryable());
        assert!(LlmProviderError::HttpStatus { status: 502, body: "srv".into() }.is_retryable());
        assert!(LlmProviderError::HttpStatus { status: 429, body: "rate".into() }.is_retryable());
        assert!(!LlmProviderError::HttpStatus { status: 400, body: "bad".into() }.is_retryable());
        assert!(!LlmProviderError::HttpStatus { status: 401, body: "auth".into() }.is_retryable());
        assert!(!LlmProviderError::HttpStatus { status: 404, body: "nf".into() }.is_retryable());
    }

    #[test]
    fn is_retryable_request_serialize() {
        let serde_err = serde_json::from_str::<i32>("not-a-number").unwrap_err();
        assert!(!LlmProviderError::RequestSerialize(serde_err).is_retryable());
    }

    #[test]
    fn is_retryable_response_parse() {
        let serde_err = serde_json::from_str::<i32>("x").unwrap_err();
        assert!(!LlmProviderError::ResponseParse { source: serde_err, body: "preview".into() }.is_retryable());
    }

    #[test]
    fn is_retryable_abnormal_finish_not_retryable() {
        let length = LlmProviderError::AbnormalFinish(AbnormalFinishReason::Length("partial".into()));
        assert!(!length.is_retryable());
    }

    #[test]
    fn is_retryable_continuation_exceeded_not_retryable() {
        assert!(!LlmProviderError::ContinuationExceeded(60_000).is_retryable());
    }

    #[test]
    fn abnormal_finish_length_display_omits_partial_text() {
        let e = LlmProviderError::AbnormalFinish(AbnormalFinishReason::Length("a-long-partial-text".into()));
        let s = e.to_string();
        assert_eq!(s, "abnormal finish: finish_reason=length");
        // partial 文本不得泄漏进 Display（避免大段文本污染日志）
        assert!(!s.contains("a-long-partial-text"));
    }

    #[test]
    fn continuation_exceeded_display() {
        let e = LlmProviderError::ContinuationExceeded(60_000);
        assert_eq!(e.to_string(), "LLM continuation exceeded 60000 chars");
    }
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cd server && cargo test --lib modules::translation::providers::tests`
Expected: 编译失败，`is_retryable` 方法不存在 / `AbnormalFinishReason` 未定义 / `ContinuationExceeded` 不存在。

- [ ] **Step 3: 替换 `LlmProviderError` 定义**

将 `server/src/modules/translation/providers/mod.rs` 中现有的（约 43-49 行）：

```rust
#[derive(thiserror::Error, Debug)]
pub enum LlmProviderError {
    #[error("模型返回被截断, 原始返回文本: {0}", )]
    Truncated(String),  // 返回被截断
    
    
}
```

替换为：

```rust
/// LLM 返回了非 "stop" 的异常 finish_reason。
/// 本期仅实现 Length；未来 ContentFilter 等在此枚举扩展即可，
/// 无需改动 LlmProviderError 其他变体或 LlmClient 主 match 骨架（OCP）。
#[derive(Debug, thiserror::Error)]
pub enum AbnormalFinishReason {
    /// finish_reason=length：因最大长度被截断，携带已生成的部分文本。
    /// 由 LlmClient 续写拼接，不向上层暴露。
    #[error("finish_reason=length")]
    Length(String),

    // —— 未来扩展（本期不实现，仅预留位置）——
    // #[error("finish_reason=content_filter")]
    // ContentFilter { partial: String },
}

#[derive(thiserror::Error, Debug)]
pub enum LlmProviderError {
    /// 请求体序列化失败（输入不可变，不可重试）
    #[error("LLM request body serialize failed: {0}")]
    RequestSerialize(#[from] serde_json::Error),

    /// 网络层错误：连接 / 超时 / 读响应体失败（可重试）
    #[error("LLM network request failed: {0}")]
    Network(#[from] reqwest::Error),

    /// API 返回非 2xx，保留状态码供上层重试判断
    #[error("LLM API error: status={status}, body={body}")]
    HttpStatus { status: u16, body: String },

    /// 响应 JSON 解析失败，body 为截断预览（≤500 chars）便于排查
    #[error("LLM response parse failed: {source}, body={body}")]
    ResponseParse {
        source: serde_json::Error,
        body: String,
    },

    /// 异常 finish_reason（聚合入口）
    #[error("abnormal finish: {0}")]
    AbnormalFinish(AbnormalFinishReason),

    /// 续写累积长度超过安全上限，防 LLM 死循环
    #[error("LLM continuation exceeded {0} chars")]
    ContinuationExceeded(usize),
}

impl LlmProviderError {
    /// 重试决策依据：仅网络错误与 5xx/429 值得重试。
    pub fn is_retryable(&self) -> bool {
        match self {
            LlmProviderError::Network(_) => true,
            LlmProviderError::HttpStatus { status, .. } => *status >= 500 || *status == 429,
            _ => false,
        }
    }
}
```

- [ ] **Step 4: 运行测试，确认通过**

Run: `cd server && cargo test --lib modules::translation::providers::tests`
Expected: 7 个测试全部 PASS。

- [ ] **Step 5: Commit**

```bash
cd server
git add src/modules/translation/providers/mod.rs
git commit -m "feat(translation): add LlmProviderError with is_retryable + AbnormalFinishReason"
```

---

## Task 2: 全链路类型替换 + 续写下沉重构

> **原子编译单元**：以下 Step 1-4 全部完成后才能 `cargo build`。中间步骤不要单独 build 或 commit。

**Files:**
- Modify: `server/src/modules/translation/providers/openai_chat.rs`
- Modify: `server/src/modules/translation/providers/mod.rs`
- Modify: `server/src/modules/translation/llm_client.rs`
- Modify: `server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs`

- [ ] **Step 1: 改造 `openai_chat.rs::complete`**

1a. 修改文件顶部 `use`（第 1-12 行）。将：

```rust
use anyhow::{Result, anyhow};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::warn;
use std::time::Duration;

use super::{LlmCompletion, Usage};
use crate::{
    modules::translation::llm_client::{LlmClientRequestConfig, LlmMessage},
    utils::json_helper::json_value_merge,
};
```

替换为（删除 `anyhow`、`tracing::warn` 的独立 import 与 `LlmCompletion`；新增 `LlmProviderError`、`AbnormalFinishReason`）：

```rust
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

use super::{AbnormalFinishReason, LlmProviderError, Usage};
use crate::{
    modules::translation::llm_client::{LlmClientRequestConfig, LlmMessage},
    utils::json_helper::json_value_merge,
};
```

1b. 将整个 `complete` 方法（当前约第 53-156 行）替换为下面的版本。关键变更：签名返回 `Result<String, LlmProviderError>`；5 类错误映射到 `LlmProviderError` 变体；`finish_reason` 分支匹配；删除 `truncated` 布尔与对应的 warn 块；保留你已加的 trace pretty-json 块（仅把其中的 `warn!` 改为全限定 `tracing::warn!`）。

```rust
    pub async fn complete(
        &self,
        messages: &Vec<LlmMessage>,
    ) -> Result<String, LlmProviderError> {
        let url = format!("{}/chat/completions", self.req_config.base_url.trim_end_matches('/'));

        let req_body_str = {
            let mut chat_request_body = json!({
                "model": self.req_config.model_id,
                "messages": messages,
            });

            if let Some(extra_params) = &self.req_config.extra_param {
                json_value_merge(&mut chat_request_body, extra_params);
            }

            // 序列化失败靠 #[from] 自动转 RequestSerialize
            let json_text = serde_json::to_string(&chat_request_body)?;
            tracing::trace!(
                body = %serde_json::to_string_pretty(&chat_request_body).unwrap_or_else(|e| {
                    tracing::warn!("chat request to_string_pretty fail: {}", e);
                    json_text.clone()
                }),
                "LLM chat request body"
            );

            json_text
        };

        tracing::debug!(
            model = self.req_config.model_id,
            url = %url,
            msg_count = messages.len(),
            "LLM chat request sending"
        );

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", &self.req_config.api_key))
            .header("Content-Type", "application/json")
            .body(req_body_str)
            .send()
            .await
            .map_err(|e| {
                tracing::error!(model = %self.req_config.model_id, url = %url, error = %e, "LLM chat request send failed");
                LlmProviderError::Network(e)
            })?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            tracing::error!(model = %self.req_config.model_id, status = %status, body = %body, "LLM chat API error response");
            return Err(LlmProviderError::HttpStatus { status: status.as_u16(), body });
        }

        // 读响应体失败靠 #[from] 自动转 Network
        let resp_body = resp.text().await?;

        let chat_resp: ChatResponse = serde_json::from_str(&resp_body).map_err(|e| {
            let preview = &resp_body[..resp_body.floor_char_boundary(resp_body.len().min(500))];
            tracing::error!(error = %e, body_preview = %preview, "LLM chat response parse failed");
            LlmProviderError::ResponseParse { source: e, body: preview.to_string() }
        })?;

        let choice = chat_resp.choices.first();
        let text = choice.map(|c| c.message.content.clone()).unwrap_or_default();
        let finish = choice.and_then(|c| c.finish_reason.as_deref());

        tracing::debug!(
            model = self.req_config.model_id,
            result_chars = text.chars().count(),
            finish_reason = finish.unwrap_or("none"),
            prompt_tokens = chat_resp.usage.prompt_tokens,
            completion_tokens = chat_resp.usage.completion_tokens,
            total_tokens = chat_resp.usage.total_tokens,
            cached_tokens = chat_resp.usage.prompt_tokens_details.cached_tokens,
            reasoning_tokens = chat_resp.usage.completion_tokens_details.reasoning_tokens,
            "LLM chat response received"
        );
        tracing::trace!(text_preview = %&text[..text.floor_char_boundary(text.len())], "LLM chat response text");

        match finish {
            None | Some("stop") => Ok(text),
            Some("length") => Err(LlmProviderError::AbnormalFinish(AbnormalFinishReason::Length(text))),
            Some(other) => {
                tracing::warn!(finish_reason = other, "unhandled abnormal finish_reason, returning text as-is");
                Ok(text)
            }
        }
    }
```

- [ ] **Step 2: 改造 `providers/mod.rs`（删 `LlmCompletion` + 改签名）**

2a. 删除 `LlmCompletion` 结构体（当前约第 9-14 行），整段移除：

```rust
/// LLM 单次调用的完整返回结果
pub struct LlmCompletion {
    pub text: String,
    /// true 表示 finish_reason == "length"，响应被截断，内容可能不完整
    pub truncated: bool,
}
```

2b. 删除文件顶部的 `use anyhow::Result;`（当前第 6 行）。

2c. 将 `LlmProvider::complete` 方法（当前约第 57-63 行）：

```rust
impl LlmProvider {
    pub async fn complete(&self, messages: &Vec<LlmMessage>) -> Result<LlmCompletion> {
        match self {
            LlmProvider::OpenAIChat(p) => p.complete(messages).await,
            LlmProvider::OpenAIResponses(_) => todo!("未实现resonses接口的provider"),
        }
    }
```

签名改为返回 `Result<String, LlmProviderError>`（`match` 体不变，子调用类型已一致）：

```rust
impl LlmProvider {
    pub async fn complete(&self, messages: &Vec<LlmMessage>) -> Result<String, LlmProviderError> {
        match self {
            LlmProvider::OpenAIChat(p) => p.complete(messages).await,
            LlmProvider::OpenAIResponses(_) => todo!("未实现responses接口的provider"),
        }
    }
```

- [ ] **Step 3: 改造 `llm_client.rs`（续写下沉 + 签名）**

3a. 修改文件顶部 `use`（第 1-6 行）。将：

```rust
use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::providers::{LlmCompletion, LlmProvider};
use super::rate_limiter::LlmRateLimiter;
use crate::config::{LlmProviderConfig, ProviderKind};
```

替换为：

```rust
use serde::{Deserialize, Serialize};

use super::providers::{AbnormalFinishReason, LlmProvider, LlmProviderError};
use super::rate_limiter::LlmRateLimiter;
use crate::config::{LlmProviderConfig, ProviderKind};
```

3b. 在文件顶部 `use` 之后、`MessageRole` 定义之前，新增模块级常量（从 `bootstrap_agent.rs` 迁入；续写提示词已**去掉 JSON 假设**，因为 `LlmClient` 是通用层，翻译等非 JSON 输出也走此路径）：

```rust
/// 续写累积长度安全上限，防止 LLM 因持续 finish_reason=length 而死循环。
const MAX_CONTINUATION_CHARS: usize = 60_000;

/// 续写提示词（通用化，不假设输出是 JSON）。
const CONTINUATION_PROMPT: &str = "Your response was cut off due to output length limit. \
     Continue from exactly where you left off. \
     Do NOT restart from the beginning. Do NOT repeat what you already wrote.";
```

3c. 将整个 `complete` 方法（当前第 121-150 行，含上方注释）替换为续写下沉重构版本：

```rust
    /// 发送请求到 LLM，自动处理限流、续写、重试。
    ///
    /// - 续写：provider 返回 `AbnormalFinish(Length)` 时，追加 assistant/user 消息
    ///   并重新请求，直到拿到完整文本；累积超过 `MAX_CONTINUATION_CHARS` 抛
    ///   `ContinuationExceeded`。续写不消耗重试计数。
    /// - 重试：其他错误按 `is_retryable()` 决定是否退避重试（≤ max_retries）。
    /// - 对外只返回拼接后的完整 `String`，上层无感截断。
    pub async fn complete(&self, messages: &Vec<LlmMessage>) -> Result<String, LlmProviderError> {
        let mut working = messages.to_vec();
        let mut accumulated = String::new();
        let mut attempts = 0u32;
        let mut delay = std::time::Duration::from_secs(1);

        loop {
            // 有限流器则获取许可，否则直接放行（每次 provider 调用，含续写轮，都计限流）
            let _permit = match &self.limiter {
                Some(lim) => Some(lim.acquire().await),
                None => None,
            };

            match self.provider.complete(&working).await {
                Ok(text) => {
                    accumulated.push_str(&text);
                    return Ok(accumulated);
                }

                // 截断 → 续写（独立于重试计数，靠 MAX_CONTINUATION_CHARS 兜底）
                Err(LlmProviderError::AbnormalFinish(AbnormalFinishReason::Length(part))) => {
                    accumulated.push_str(&part);
                    if accumulated.chars().count() > MAX_CONTINUATION_CHARS {
                        return Err(LlmProviderError::ContinuationExceeded(MAX_CONTINUATION_CHARS));
                    }
                    tracing::warn!(
                        accumulated_chars = accumulated.chars().count(),
                        "LLM response truncated (finish_reason=length), requesting continuation"
                    );
                    working.push(LlmMessage::assistant(part));
                    working.push(LlmMessage::user(CONTINUATION_PROMPT));
                    continue;
                }

                // 其他错误 → 按 is_retryable 决定重试
                Err(e) => {
                    if e.is_retryable() && attempts < self.max_retries {
                        attempts += 1;
                        tracing::warn!(
                            attempt = attempts,
                            error = %e,
                            delay_ms = delay.as_millis(),
                            "LLM request failed, retrying"
                        );
                        tokio::time::sleep(delay).await;
                        delay *= 2;
                        continue;
                    }
                    return Err(e);
                }
            }
        }
    }
```

- [ ] **Step 4: 改造 `bootstrap_agent.rs`（删续写方法 + run_segment 适配）**

4a. 删除模块级常量（当前第 12 行）：

```rust
const MAX_CONTINUATION_CHARS: usize = 60_000;
```

（已迁入 `llm_client.rs`。注意保留 `MAX_RETRIES: usize = 5`，那是 `run_segment` 的解析重试上限，与本次无关。）

4b. 删除整个 `complete_with_continuation` 方法（当前约第 210-248 行，从 `/// 调用 LLM，若 finish_reason=length...` 注释到方法闭合的 `}`）。该方法及其文档注释整段移除。

4c. 在 `run_segment` 中（当前约第 294 行），将：

```rust
            let raw = self.complete_with_continuation(&llm_history).await?;
```

替换为直接调用 `LlmClient`（内部已续写，`raw` 即完整文本；`?` 靠 anyhow 对 `std::error::Error` 的 blanket `From` 把 `LlmProviderError` 转成 anyhow）：

```rust
            let raw = self.llm_client.complete(&llm_history).await?;
```

- [ ] **Step 5: 全链路编译验证**

Run: `cd server && cargo build`
Expected: 编译成功，无错误。可能存在的 warning：`role_name` 未使用（openai_chat.rs 既有 dead code，非本次引入，可忽略）、`ChatMessage` 序列化结构体未使用（既有）。若出现 `LlmCompletion` / `anyhow` 相关错误，回查 Step 1-4 是否遗漏引用清理。

- [ ] **Step 6: 运行全部测试，确认无回归**

Run: `cd server && cargo test`
Expected: Task 1 的 7 个新测试 PASS；现有测试不回归（无 FAIL）。若现有 bootstrap 相关测试因续写行为变化失败，需具体排查（预期：续写语义对外不变，仍产出完整文本，不应有回归）。

- [ ] **Step 7: Commit**

```bash
cd server
git add src/modules/translation/providers/openai_chat.rs \
        src/modules/translation/providers/mod.rs \
        src/modules/translation/llm_client.rs \
        src/modules/translation/premium/bootstrap/bootstrap_agent.rs
git commit -m "refactor(translation): replace anyhow with LlmProviderError, sink continuation to LlmClient"
```

---

## 测试策略说明

- **已覆盖（Task 1）**：`LlmProviderError::is_retryable()` 各变体分支、`Display` 输出（含「partial 不泄漏进 Display」约束）。这些是纯函数，高价值、低成本。
- **未覆盖（明确决策）**：`LlmClient` 续写/重试循环、`openai_chat` 的 `finish_reason` 分支匹配。原因：需注入 mock provider（`LlmProvider` 是 enum，mock 要么加 `#[cfg(test)]` stub 变体要么抽 trait，成本超出本次收益）。验证手段改为 `cargo build`（类型系统保证 match 穷尽）+ `cargo test`（现有测试不回归）+ 实际翻译运行时观察 `tracing` 日志（续写 warn、重试 warn）。若后续需要，可作为独立 task 引入 trait 抽象。
