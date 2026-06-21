# LlmClient response_format 支持与降级兜底重构 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 `LlmClient` 支持 `response_format`（json_schema strict）结构化输出，strict 截断时透明降级到续写兜底；agent 能定制 `extra_param`；请求参数结构体化并用生命周期避免 clone history。

**Architecture:** agent 通过 `LlmRequest<'a>`（带生命周期，借用 history/system/schema）表达意图；`LlmClient::complete` 内部两阶段 —— Phase 1 strict（response_format=json_schema）一次性尝试，截断则换轨道到 Phase 2 续写兜底（response_format=None，复用现有续写循环）；provider 签名分离 system/history，按 `ProviderExecConfig` 分级构造请求。schema 由 `BootStrapAgent` 启动时缓存一次。

**Tech Stack:** Rust, thiserror 2, reqwest, serde_json, schemars, tokio, tracing。

**Spec:** `docs/superpowers/specs/2026-06-21-llm-client-response-format-design.md`

---

## ⚠️ 编译耦合说明（必读）

本次重构贯穿 provider → llm_client → bootstrap 链路（`complete` 签名变 `execute` + `LlmRequest` 新结构）。与上次 LlmProviderError 重构同理：

- **Task 1**（config `ResponseFormatTier`）可独立编译 + 测试，单独 commit。
- **Task 2-4**（provider execute / llm_client LlmRequest+complete / bootstrap 适配）构成**一个原子编译单元**，中间状态不可编译。`cargo build` 验证在 Task 4 完成 + Task 5 进行。不要在 Task 2-3 中间单独 build 或 commit。

## 文件结构

| 文件 | 责任 | 本次操作 |
|------|------|---------|
| `server/src/config.rs` | `ResponseFormatTier` 枚举；`LlmModelConfig`/`RawModelConfig` 加 tier 字段 | 新增枚举 + 字段 |
| `server/src/modules/translation/providers/mod.rs` | `ProviderExecConfig`/`ResponseFormatSpec`；`LlmProvider::execute` | 新增结构体 + 改签名 |
| `server/src/modules/translation/providers/openai_chat.rs` | `complete` → `execute`（system/history/cfg 分离，分级构造，引用拼接不 clone history） | 改方法 |
| `server/src/modules/translation/llm_client.rs` | `LlmRequest<'a>`；`LlmClient` 加字段；`complete` 改两阶段兜底 | 新增结构体 + 改控制流 |
| `server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs` | schema 缓存；`build_system_prompt` 拆 strict/fallback；`run_segment` 用 `LlmRequest` | 改 agent |

---

## Task 1: config `ResponseFormatTier` 枚举 + serde 测试

**Files:**
- Modify: `server/src/config.rs`（新增枚举 + `LlmModelConfig`/`RawModelConfig` 字段）
- Test: `server/src/config.rs`（末尾新增 `#[cfg(test)]` 模块）

> 独立可编译可测。现有 `LlmModelConfig.extra_params`/`RawModelConfig.extra_params` 不动。

- [ ] **Step 1: 写失败测试**

在 `server/src/config.rs` **末尾**追加：

```rust
#[cfg(test)]
mod response_format_tests {
    use super::*;

    #[test]
    fn tier_serde_snake_case() {
        let none: ResponseFormatTier = serde_json::from_str("\"none\"").unwrap();
        assert_eq!(none, ResponseFormatTier::None);
        let obj: ResponseFormatTier = serde_json::from_str("\"json_object\"").unwrap();
        assert_eq!(obj, ResponseFormatTier::JsonObject);
        let schema: ResponseFormatTier = serde_json::from_str("\"json_schema\"").unwrap();
        assert_eq!(schema, ResponseFormatTier::JsonSchema);
    }

    #[test]
    fn tier_default_is_none() {
        assert_eq!(ResponseFormatTier::default(), ResponseFormatTier::None);
    }

    #[test]
    fn tier_serde_roundtrip() {
        let s = serde_json::to_string(&ResponseFormatTier::JsonSchema).unwrap();
        assert_eq!(s, "\"json_schema\"");
    }
}
```

- [ ] **Step 2: 运行测试，确认失败**

Run: `cd server && cargo test --lib response_format_tests`
Expected: 编译失败（`ResponseFormatTier` 未定义）。

- [ ] **Step 3: 新增 `ResponseFormatTier` 枚举**

在 `server/src/config.rs` 顶部（其他 pub struct 附近，如 `ProviderKind` 之后）新增：

```rust
/// model 支持的 response_format 能力上限。默认 None（不支持）。
/// 本期 strict 仅在 JsonSchema 档触发；JsonObject 档声明但续写路径不使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseFormatTier {
    None,
    JsonObject,
    JsonSchema,
}
impl Default for ResponseFormatTier {
    fn default() -> Self {
        Self::None
    }
}
```

- [ ] **Step 4: `LlmModelConfig` 加字段**

将 `config.rs` 中的（约 85-89 行）：

```rust
#[derive(Debug, Clone)]
pub struct LlmModelConfig {
    pub extra_params: serde_json::Value,
    pub segment_size: Option<usize>,
}
```

改为：

```rust
#[derive(Debug, Clone)]
pub struct LlmModelConfig {
    pub extra_params: serde_json::Value,
    pub segment_size: Option<usize>,
    /// model 支持的 response_format 能力上限，默认 None
    pub response_format: ResponseFormatTier,
}
```

- [ ] **Step 5: `RawModelConfig` 加字段 + 反序列化默认**

将 `config.rs` 中的（约 353-357 行）：

```rust
#[derive(Debug, Clone, Deserialize)]
struct RawModelConfig {
    extra_params: Option<toml::Value>,
    segment_size: Option<usize>,
}
```

改为：

```rust
#[derive(Debug, Clone, Deserialize)]
struct RawModelConfig {
    extra_params: Option<toml::Value>,
    segment_size: Option<usize>,
    #[serde(default)]
    response_format: ResponseFormatTier,
}
```

- [ ] **Step 6: 反序列化处填充 `response_format`**

找到 `RawModelConfig` → `LlmModelConfig` 的转换处（搜索 `extra_params:` 在构造 `LlmModelConfig` 的地方，约 config.rs:134-142 区域，形如 `LlmModelConfig { extra_params, segment_size }`），补上 `response_format`：

```rust
// 原：
// LlmModelConfig { extra_params, segment_size }
// 改为：
LlmModelConfig {
    extra_params,
    segment_size,
    response_format: m.response_format,
}
```

（变量名按实际上下文调整；`m` 是 RawModelConfig。若转换处变量名不同，用实际名。）

- [ ] **Step 7: 运行测试，确认通过**

Run: `cd server && cargo test --lib response_format_tests`
Expected: 3 个测试 PASS。

- [ ] **Step 8: 全量编译确认（其他构造 LlmModelConfig 处可能需补字段）**

Run: `cd server && cargo build 2>&1 | grep -E "error|missing field"`
Expected: 若有 `missing field response_format` 错误，在对应构造 `LlmModelConfig { ... }` 处补 `response_format: ResponseFormatTier::default()`（或从 RawModelConfig 透传）。修到 build 成功。

- [ ] **Step 9: Commit**

```bash
cd server
git add src/config.rs
git commit -m "feat(config): add ResponseFormatTier to LlmModelConfig"
```

---

## Task 2: provider 层 —— `ProviderExecConfig` + `execute` 签名

> **原子编译单元开始**。Task 2-4 全部完成后才能 build。中间不要单独 build/commit。

**Files:**
- Modify: `server/src/modules/translation/providers/mod.rs`
- Modify: `server/src/modules/translation/providers/openai_chat.rs`

- [ ] **Step 1: `mod.rs` 新增 `ProviderExecConfig` / `ResponseFormatSpec`**

在 `server/src/modules/translation/providers/mod.rs` 的 `LlmProviderError` impl 块之后、`pub enum LlmProvider` 之前，新增：

```rust
/// 一次 provider 请求的执行配置。client 按 Phase 构造，借用 LlmRequest 的数据。
pub struct ProviderExecConfig<'a> {
    pub response_format: ResponseFormatSpec<'a>,
    /// 合并后的 extra_params（config ⊕ agent overlay）
    pub extra_params: &'a serde_json::Value,
}

/// response_format 的具体形态。Phase 1 用 JsonSchema；Phase 2 续写用 None。
pub enum ResponseFormatSpec<'a> {
    None,
    JsonObject,
    /// json_schema strict：schema 借用 LlmRequest.schema，不 clone
    JsonSchema { schema: &'a serde_json::Value },
}
```

- [ ] **Step 2: `mod.rs` 改 `LlmProvider::complete` → `execute`**

将 `mod.rs` 中（约 103-109 行）：

```rust
impl LlmProvider {
    pub async fn complete(&self, messages: &Vec<LlmMessage>) -> Result<String, LlmProviderError> {
        match self {
            LlmProvider::OpenAIChat(p) => p.complete(messages).await,
            LlmProvider::OpenAIResponses(_) => todo!("未实现responses接口的provider"),
        }
    }
```

改为（system/history 分离，按 cfg 构造）：

```rust
impl LlmProvider {
    /// 发送一次请求。system 与 history 分离：system 按 Phase 切换，history 借用续写。
    pub async fn execute(
        &self,
        system: &str,
        history: &Vec<LlmMessage>,
        cfg: &ProviderExecConfig<'_>,
    ) -> Result<String, LlmProviderError> {
        match self {
            LlmProvider::OpenAIChat(p) => p.execute(system, history, cfg).await,
            LlmProvider::OpenAIResponses(_) => todo!("未实现responses接口的provider"),
        }
    }
```

- [ ] **Step 3: `openai_chat.rs` 改 `complete` → `execute`**

将 `server/src/modules/translation/providers/openai_chat.rs` 的 `use` 与 `complete` 方法整体替换。

**3a.** `use` 行（第 6-10 行）改为：

```rust
use super::{ProviderExecConfig, ResponseFormatSpec, LlmProviderError, Usage};
use crate::{
    modules::translation::llm_client::{LlmClientRequestConfig, LlmMessage},
    utils::json_helper::json_value_merge,
};
```

（保留 `LlmClientRequestConfig` —— `OpenAIChatProvider.req_config` 字段仍是该类型；删除 `AbnormalFinishReason` 直接导入，改用 `super::AbnormalFinishReason` 全限定；新增 `ProviderExecConfig`/`ResponseFormatSpec`。）

**3b.** 将整个 `complete` 方法（约 51-141 行）替换为 `execute`：

```rust
    /// 发送一次 chat 请求。system 现造（clone 字符串，廉价），与 history 引用拼接，**不 clone history**。
    /// response_format 按 cfg 分级构造；extra_params 从 cfg（已合并）merge。
    pub async fn execute(
        &self,
        system: &str,
        history: &Vec<LlmMessage>,
        cfg: &ProviderExecConfig<'_>,
    ) -> Result<String, LlmProviderError> {
        let url = format!("{}/chat/completions", self.req_config.base_url.trim_end_matches('/'));

        let req_body_str = {
            // system 每次现造（仅 clone system 字符串）
            let system_msg = LlmMessage::system(system);
            // 引用拼接 [system, ...history]，不 clone history 内容
            let msgs: Vec<&LlmMessage> = std::iter::once(&system_msg)
                .chain(history.iter())
                .collect();

            let mut chat_request_body = json!({
                "model": self.req_config.model_id,
                "messages": msgs,
            });

            // response_format 按 cfg 分级构造
            match &cfg.response_format {
                ResponseFormatSpec::None => {}
                ResponseFormatSpec::JsonObject => {
                    chat_request_body["response_format"] = json!({ "type": "json_object" });
                }
                ResponseFormatSpec::JsonSchema { schema } => {
                    // name 取自 schema 的 title（schemars 生成的 schema 含 title，如 "BootstrapState"）
                    let name = schema.get("title").and_then(|t| t.as_str()).unwrap_or("output");
                    chat_request_body["response_format"] = json!({
                        "type": "json_schema",
                        "json_schema": { "name": name, "strict": true, "schema": schema }
                    });
                }
            }

            // extra_params（已由 client 合并 config ⊕ agent）merge 进请求体
            json_value_merge(&mut chat_request_body, cfg.extra_params);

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
            msg_count = history.len() + 1, // +1 for system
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
            Some("length") => Err(LlmProviderError::AbnormalFinish(
                super::AbnormalFinishReason::Length(text),
            )),
            Some(other) => {
                tracing::warn!(finish_reason = other, "unhandled abnormal finish_reason, returning text as-is");
                Ok(text)
            }
        }
    }
```

> 注意：`AbnormalFinishReason` 改用 `super::AbnormalFinishReason` 全限定（因为 Step 3a 删了它的直接 import）。若编译报未导入，确认用全限定路径。

---

## Task 3: llm_client 层 —— `LlmRequest<'a>` + `complete` 两阶段兜底

**Files:**
- Modify: `server/src/modules/translation/llm_client.rs`

- [ ] **Step 1: `use` 补充 + 新增 `LlmRequest<'a>`**

将 `llm_client.rs` 顶部 `use`（第 1-5 行）改为：

```rust
use serde::{Deserialize, Serialize};

use super::providers::{
    AbnormalFinishReason, LlmProvider, LlmProviderError, ProviderExecConfig, ResponseFormatSpec,
};
use super::rate_limiter::LlmRateLimiter;
use crate::config::{LlmProviderConfig, ProviderKind, ResponseFormatTier};
```

在 `LlmClientRequestConfig` impl 之后、`LlmClient` 之前（约第 85 行后），新增 `LlmRequest`：

```rust
/// 一次 LLM 调用的完整意图。生命周期 'a 绑定 agent 作用域内的数据，零 clone。
///
/// - `history`：user/assistant 对话（**不含 system**）；续写时 push 到它，成功后 truncate 清理。
/// - `system`：主 system prompt。结构化 strict 时作为 strict prompt（精简）；非结构化时为唯一 system。
/// - `fallback_system`：降级 system（含 schema + 防御文案）。Some 启用 Phase 2 兜底；None 则 strict 失败直接 Err。
/// - `schema`：结构化意图。Some 且 model tier==JsonSchema 时触发 Phase 1 strict；None 为非结构化（纯续写）。
/// - `extra_param_overlay`：agent 覆盖层，shallow merge 到 config extra_params（同名字段覆盖）。
pub struct LlmRequest<'a> {
    pub history: &'a mut Vec<LlmMessage>,
    pub system: &'a str,
    pub fallback_system: Option<&'a str>,
    pub schema: Option<&'a serde_json::Value>,
    pub extra_param_overlay: Option<&'a serde_json::Value>,
}
```

- [ ] **Step 2: `LlmClient` 加字段**

将 `LlmClient` 结构（约 91-97 行）改为：

```rust
pub struct LlmClient {
    provider: LlmProvider,
    limiter: Option<std::sync::Arc<LlmRateLimiter>>,
    max_retries: u32,
    /// bootstrap 单次调用参考文本大小（scalar 数）
    pub segment_size: usize,
    /// 当前 model 的 config extra_params（extra_param 合并的 base）
    config_extra_params: serde_json::Value,
    /// 当前 model 的 response_format 能力（判断能否 Phase 1 strict）
    response_format_tier: ResponseFormatTier,
}
```

- [ ] **Step 3: `with_provider` 填充新字段**

将 `with_provider`（约 100-110 行）改为：

```rust
    pub fn with_provider(cfg: impl AsRef<LlmProviderConfig>, model_id: &str) -> Self {
        let limiter = Self::build_limiter(&cfg);
        let segment_size = cfg.as_ref().segment_size;
        let request_config = LlmClientRequestConfig::with_provider_config(model_id, cfg);
        // 从 model config 读 extra_params（合并 base）与 response_format tier
        let model_cfg = cfg.as_ref().models.get(model_id);
        let config_extra_params = model_cfg
            .map(|m| m.extra_params.clone())
            .unwrap_or_else(|| serde_json::json!({}));
        let response_format_tier = model_cfg
            .map(|m| m.response_format)
            .unwrap_or_default();
        Self {
            provider: LlmProvider::build(request_config),
            limiter,
            max_retries: 3,
            segment_size,
            config_extra_params,
            response_format_tier,
        }
    }
```

- [ ] **Step 4: 重写 `complete` 为两阶段兜底**

将整个 `complete` 方法（约 132-219 行，含其 doc comment）替换为：

```rust
    /// 发送请求到 LLM，自动处理限流、续写、重试，并支持 response_format 降级兜底。
    ///
    /// **两阶段**（client 透明，agent 只看 Ok/Err）：
    /// - **Phase 1（strict）**：仅当 `schema` 提供 且 model tier==JsonSchema 时，发一次
    ///   `response_format=json_schema` 请求。成功即返回；截断（finish_reason=length）则丢弃残片，
    ///   换轨道到 Phase 2（**绝不在 strict 内续写** —— strict 截断不可恢复）。
    /// - **Phase 2（续写兜底）**：response_format=None，用 `fallback_system`（或主 system）跑续写循环。
    ///   复用现有续写逻辑（push/truncate/轮次+长度上限）。
    ///
    /// **无状态**：每次 complete 独立从 Phase 1 开始，不记忆「上次降过级」。
    ///
    /// **history 修改契约**：续写时 push 到 `request.history`；Ok 成功 truncate 回调用前长度（agent 拿到干净 history）；
    /// Err 失败不清理（保留续写消息交 agent 决断）。
    pub async fn complete<'a>(
        &self,
        request: LlmRequest<'a>,
    ) -> Result<String, LlmProviderError> {
        // ── extra_param 合并：config 为 base，agent overlay 覆盖同名字段（shallow merge）──
        let mut merged_extra = self.config_extra_params.clone();
        if let Some(overlay) = request.extra_param_overlay {
            json_value_merge(&mut merged_extra, overlay);
        }

        // ── Phase 1: strict 尝试（仅当 schema 提供 且 model 声明支持 json_schema）──
        let can_strict =
            request.schema.is_some() && self.response_format_tier == ResponseFormatTier::JsonSchema;
        if can_strict {
            let cfg = ProviderExecConfig {
                response_format: ResponseFormatSpec::JsonSchema {
                    schema: request.schema.unwrap(),
                },
                extra_params: &merged_extra,
            };
            match self
                .provider
                .execute(request.system, request.history, &cfg)
                .await
            {
                Ok(text) => {
                    // Phase 1 不修改 history（strict 一次性请求，不 push 续写消息），直接返回
                    return Ok(text);
                }
                // strict 截断 = 残缺 JSON，丢弃残片，进 Phase 2（绝不在 strict 内续写）
                Err(LlmProviderError::AbnormalFinish(AbnormalFinishReason::Length(_))) => {
                    tracing::warn!(
                        "strict json_schema response truncated, falling back to continuation mode"
                    );
                }
                Err(e) => return Err(e), // 其他错误（网络/HTTP/解析）直接返回
            }
        }

        // ── Phase 2: 续写兜底（或非结构化的正常续写）──
        // system 选择：有 fallback_system（含 schema）用它；否则用主 system（非结构化）。
        // response_format 恒为 None —— 续写与 response_format 冲突，续写路径绝不带它。
        let system = request.fallback_system.unwrap_or(request.system);
        let cfg = ProviderExecConfig {
            response_format: ResponseFormatSpec::None,
            extra_params: &merged_extra,
        };

        // 续写循环（复用现有逻辑：push/truncate、轮次+长度双上限、Ok 时 truncate）
        let initial_len = request.history.len();
        let mut accumulated = String::new();
        let mut attempts = 0u32;
        let mut delay = std::time::Duration::from_secs(1);
        let mut continuation_rounds = 0usize;

        loop {
            // 有限流器则获取许可，否则直接放行（每次 provider 调用，含续写轮，都计限流）
            let _permit = match &self.limiter {
                Some(lim) => Some(lim.acquire().await),
                None => None,
            };

            match self.provider.execute(system, request.history, &cfg).await {
                Ok(text) => {
                    accumulated.push_str(&text);
                    // 成功：清理续写期间追加的消息，history 恢复到调用前状态
                    request.history.truncate(initial_len);
                    return Ok(accumulated);
                }
                // 截断 → 续写（push 到 history，不 clone；独立于重试计数）
                Err(LlmProviderError::AbnormalFinish(AbnormalFinishReason::Length(part))) => {
                    accumulated.push_str(&part);
                    continuation_rounds += 1;
                    // 轮次上限（优先检查，快速失败防无限续写）
                    if continuation_rounds > MAX_CONTINUATION_ROUNDS {
                        return Err(LlmProviderError::ContinuationRoundsExceeded(
                            MAX_CONTINUATION_ROUNDS,
                        ));
                    }
                    // 累积长度上限
                    if accumulated.chars().count() > MAX_CONTINUATION_CHARS {
                        return Err(LlmProviderError::ContinuationExceeded(MAX_CONTINUATION_CHARS));
                    }
                    tracing::warn!(
                        accumulated_chars = accumulated.chars().count(),
                        continuation_rounds,
                        "LLM response truncated, requesting continuation"
                    );
                    request.history.push(LlmMessage::assistant(part));
                    request.history.push(LlmMessage::user(CONTINUATION_PROMPT));
                    continue; // 续写不递增 attempts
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
                    tracing::warn!(
                        accumulated_chars = accumulated.chars().count(),
                        error = %e,
                        "LLM complete exhausted retries, accumulated text discarded"
                    );
                    return Err(e); // Err 不清理 history，交 agent 决断
                }
            }
        }
    }
```

- [ ] **Step 5: 补 `json_value_merge` 导入**

在 `llm_client.rs` 的 `use` 区确认有（若无则加）：

```rust
use crate::utils::json_helper::json_value_merge;
```

> 注：原 `complete(&mut Vec)` 的调用方（bootstrap）在 Task 4 适配。Task 3 完成后整库仍未编译（bootstrap 调用旧签名），Task 4 修完 + Task 5 build。

---

## Task 4: bootstrap 层 —— schema 缓存 + 两套 prompt + run_segment 适配

**Files:**
- Modify: `server/src/modules/translation/premium/bootstrap/bootstrap_agent.rs`

- [ ] **Step 1: `build_system_prompt` 拆成 strict/fallback 两套**

将 `bootstrap_agent.rs` 的 `build_system_prompt`（约 13-64 行）替换为两个函数：

```rust
/// Phase 1（strict）用：任务 + 字段说明，不含 JSON Schema 文本、不含防御文案。
/// strict 由 response_format 在解码层强制合规，无需 prompt 提示 schema/防御。
fn build_system_prompt_strict(target_language: &str) -> String {
    format!(
        r#"You are a literary analyst running an incremental analysis pipeline.
You will receive:
1. The current analysis state (JSON), or a notice that this is the first section.
2. A new section of text to analyze.

target_language: {target_lang}
Your task: merge findings from the new section into the existing state and output the COMPLETE updated JSON.

# Output format

Output ONLY a JSON object whose TOP-LEVEL fields are EXACTLY:
  source_language, genre, tone, narration, characters, terminology,
  worldbuilding, style_notes, chapter_summary, open_questions, motifs

# Rules

- Output the FULL updated JSON every time. Merge, do not diff.
- Refine earlier entries as you gain more evidence. Correct earlier mistakes.
- Deduplicate characters and terms that refer to the same entity.
- Update `chapter_summary` to reflect the cumulative narrative so far.
- Extract only what the text evidences. Do not fabricate.
- Keep characters ≤ 20 entries, terminology ≤ 30 entries.
- Be concise. This JSON will be injected as translation context; every token counts.
- No markdown fences, no commentary outside the JSON object."#,
        target_lang = target_language,
    )
}

/// Phase 2（fallback）用：任务 + 字段说明 + 完整 JSON Schema + 防御文案。
/// schema 由调用方传入（BootStrapAgent 缓存），不再内部 schema_for!。
fn build_system_prompt_fallback(target_language: &str, schema: &serde_json::Value) -> String {
    let schema_json = serde_json::to_string_pretty(schema)
        .expect("BootstrapState schema serialization failed");
    format!(
        r#"You are a literary analyst running an incremental analysis pipeline.
You will receive:
1. The current analysis state (JSON), or a notice that this is the first section.
2. A new section of text to analyze.

target_language: {target_lang}
Your task: merge findings from the new section into the existing state and output the COMPLETE updated JSON.

# JSON Schema (for reference only — do NOT echo this in your output)

{schema}

# Critical: output format

Output ONLY a JSON object whose TOP-LEVEL fields are EXACTLY:
  source_language, genre, tone, narration, characters, terminology,
  worldbuilding, style_notes, chapter_summary, open_questions, motifs

FORBIDDEN top-level keys (these belong to the schema, NOT to your output):
  `$schema`, `title`, `description`, `type`, `properties`, `required`,
  `additionalProperties`, `$id`, `$ref`

DO NOT wrap your values inside a `properties` object — values must live at the
TOP LEVEL of the JSON, not nested under any wrapper key.

If your previous response was rejected, it is almost always because you echoed
the schema structure instead of producing an instance. Fix by flattening all
fields to the top level.

# Rules

- Output the FULL updated JSON every time. Merge, do not diff.
- Refine earlier entries as you gain more evidence. Correct earlier mistakes.
- Deduplicate characters and terms that refer to the same entity.
- Update `chapter_summary` to reflect the cumulative narrative so far.
- Extract only what the text evidences. Do not fabricate.
- Keep characters ≤ 20 entries, terminology ≤ 30 entries.
- Be concise. This JSON will be injected as translation context; every token counts.
- No markdown fences, no commentary outside the JSON object."#,
        target_lang = target_language,
        schema = schema_json,
    )
}
```

- [ ] **Step 2: `BootStrapAgent` 加 schema 缓存字段**

将 `BootStrapAgent` 结构（约 198-201 行）改为：

```rust
pub struct BootStrapAgent {
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
    /// 启动时缓存 BootstrapState 的 JSON Schema，所有 run_segment 复用（避免每次 schema_for!）。
    schema: serde_json::Value,
}
```

- [ ] **Step 3: `new()` 生成并缓存 schema**

将 `new()`（约 203-207 行）改为：

```rust
    pub fn new(llm_client: Arc<LlmClient>, config: Arc<Config>) -> Self {
        // schema_for! 只在此执行一次（运行时类型反射，昂贵）
        let schema = serde_json::to_value(schemars::schema_for!(BootstrapState))
            .expect("BootstrapState schema serialization failed");
        Self {
            llm_client,
            config,
            schema,
        }
    }
```

- [ ] **Step 4: `run_segment` 构造 `LlmRequest`（history 不含 system）**

找到 `run_segment` 内构造 `llm_history` 与调用 `complete` 的段落（约 224-260 行），改造要点：

**4a.** `llm_history` 去掉 system（system 改由 LlmRequest 传）。将：

```rust
        let user_content = gen_user_text(state, segment_text)?;
        // 稳定前缀：system 固定 → KV cache 命中
        // state_json 在单 section retry 期间不变 → 也命中
        let system_prompt = build_system_prompt(&self.config.translation_target_language);
        let mut llm_history = vec![
            LlmMessage::system(system_prompt),
            LlmMessage::user(user_content),
        ];
```

改为：

```rust
        let user_content = gen_user_text(state, segment_text)?;
        // history 不含 system（system 由 LlmRequest 单独传，按 Phase 切换 strict/fallback）
        let mut llm_history: Vec<LlmMessage> = vec![LlmMessage::user(user_content)];
        let strict_prompt = build_system_prompt_strict(&self.config.translation_target_language);
        let fallback_prompt =
            build_system_prompt_fallback(&self.config.translation_target_language, &self.schema);
```

**4b.** `truncate_history_len` 现在是 1（只有 user），无需改名，但确认其语义仍正确（标记 user 那条之前的长度）。保留原行 `let truncate_history_len = llm_history.len();`（此时 = 1）。

**4c.** 将 `complete(&mut llm_history)` 调用（约 255-260 行）改为构造 `LlmRequest`：

```rust
            let raw = match self
                .llm_client
                .complete(crate::modules::translation::llm_client::LlmRequest {
                    history: &mut llm_history,
                    system: &strict_prompt,
                    fallback_system: Some(&fallback_prompt),
                    schema: Some(&self.schema),
                    extra_param_overlay: None,
                })
                .await
            {
                Ok(raw_res) => raw_res,
                Err(err) => {
                    todo!("[bootstrap_agent.run_segment] 未实现的llm_provider错误处理{:?}", err)
                }
            };
```

> `LlmRequest` 用全限定路径或顶部 `use`。若倾向 `use`，在文件顶部 `use crate::modules::translation::llm_client::{LlmClient, LlmMessage, LlmRequest};`，调用处用 `LlmRequest { ... }`。

---

## Task 5: 全量编译 + 测试验证 + commit

> 原子编译单元在此验证。

- [ ] **Step 1: 全量编译**

Run: `cd server && cargo build`
Expected: 编译成功。可能 warning：既有 dead code（`role_name`、`openai_responses` 等，非本次引入）。若报错，按错误回查 Task 2-4：
- `LlmProviderError`/`AbnormalFinishReason` 路径 → 确认 `super::` 全限定
- `LlmRequest` 字段缺失 → 核对 Task 3 Step 1
- `execute` 参数不匹配 → 核对 Task 2 Step 2/3

- [ ] **Step 2: 运行全部测试**

Run: `cd server && cargo test`
Expected: Task 1 的 3 个 `response_format_tests` PASS；现有测试（rate_limit/normalize/splitter 等）不回归。

- [ ] **Step 3: Commit（原子编译单元统一提交）**

```bash
cd server
git add src/modules/translation/providers/mod.rs \
        src/modules/translation/providers/openai_chat.rs \
        src/modules/translation/llm_client.rs \
        src/modules/translation/premium/bootstrap/bootstrap_agent.rs
git commit -m "refactor(llm_client): support response_format with strict->continuation fallback"
```

---

## 测试策略说明

- **已覆盖（Task 1）**：`ResponseFormatTier` serde（snake_case/default/roundtrip），纯函数。
- **未覆盖（明确决策）**：`LlmClient::complete` 两阶段控制流、`openai_chat::execute` 分级构造。原因：需 mock provider（`LlmProvider` 是 enum，mock 要 stub 变体或抽 trait，成本高）。验证手段：`cargo build`（类型系统保证 match 穷尽 + 签名一致）+ `cargo test`（现有不回归）+ **端到端手动验证**（真实 doubao：正常章节 strict 一次成功；压小 max_tokens 触发降级，观察续写 warn 恢复）。
- **extra_param 合并**：复用已测试的 `json_value_merge`，不重复测。

## 端到端手动验证（Task 5 后）

1. `backend-config.toml` 给 doubao model 加 `response_format = "json_schema"` + `max_tokens = 8000`。
2. `cargo run`，跑一段 bootstrap，观察日志：
   - 正常：Phase 1 strict 成功，无 fallback warn。
   - 压测：临时改 `max_tokens = 200`，重跑，应见 `strict json_schema response truncated, falling back` warn → 续写 `requesting continuation` → 拼接成功。
3. 验证完把 `max_tokens` 改回 8000。
