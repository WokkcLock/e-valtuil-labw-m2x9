# LLM Provider 错误类型与续写下沉重设计

> 分支: `feat/trucate-continue`
> 目标: 用自定义 `LlmProviderError` 取代 provider 链路的 `anyhow::Error`，干掉 `LlmCompletion` 结构体，将「截断续写」职责从 `bootstrap_agent` 下沉到 `LlmClient`，并在 `LlmClient` 落地基于错误类型的智能重试决策。

## 背景与动机

当前 LLM 调用链路 `OpenAIChatProvider::complete → LlmProvider::complete → LlmClient::complete` 全程返回 `anyhow::Result`，存在三个问题：

1. **重试决策盲化** —— `LlmClient::complete`（`llm_client.rs:122-150`）对任何错误都无脑重试 `max_retries` 次，无法区分「网络抖动该重试」与「400 参数错误 / 解析失败不该重试」。错误类型信息在 anyhow 包装后丢失，重试循环只能靠 `Err(e)` 盲重试。

2. **截断信号错位** —— `finish_reason=length` 的截断通过 `LlmCompletion { text, truncated }` 的布尔字段返回（`openai_chat.rs:129-132, 155`），而续写逻辑（拼接 assistant/user 消息、长度安全阀）耦合在 `bootstrap_agent::complete_with_continuation`（`bootstrap_agent.rs:212-248`）。截断是「长输出的正常业务分支」，却需要每个调用方各自处理续写。

3. **错误信息扁平** —— HTTP 状态码、网络错误、序列化错误、解析错误全部被 `anyhow!` 拼成字符串，上层无法结构化判别，日志与错误上报可读性差。

## 目标

- 定义 `LlmProviderError`，按错误来源分类，保留原始错误链（`#[from]` / `#[source]`），并暴露 `is_retryable()` 供重试层判断。
- 干掉 `LlmCompletion` 结构体，`complete` 成功返回纯 `String`；截断改走 `LlmProviderError::AbnormalFinish` 错误通道。
- 将续写职责下沉到 `LlmClient`：内部 catch `AbnormalFinish(Length)` 自动续写拼接，对外只吐完整 `String`，上层彻底无感截断。
- `LlmClient` 重试循环改为基于 `is_retryable()` 的智能重试（替代无脑重试 3 次）。

## 非目标

- 不实现 `content_filter` 等其他 abnormal finish_reason（本期仅 `length`，结构预留扩展点）。
- 不改动 `LlmClient` 之外的翻译调度层（`jobs.rs` / `service.rs` / cache / SSE）。
- 不改动 `openai_responses` provider（当前 `todo!()` 未实现）。
- 不引入 HTTP mock 测试基建。

## 设计概览

```
改造前:
  provider::complete -> anyhow::Result<LlmCompletion { text, truncated }>
  LlmClient::complete -> anyhow::Result<LlmCompletion>   (无脑重试 3 次)
  bootstrap::complete_with_continuation -> 读 .truncated 字段自己续写

改造后:
  provider::complete -> Result<String, LlmProviderError>   (截断抛 AbnormalFinish::Length)
  LlmClient::complete -> Result<String, LlmProviderError>  (限流 + 续写 + 智能重试)
  bootstrap -> 直接调 llm_client.complete，拿完整 String，无感截断
```

关键约束（推导链）：干掉 `LlmCompletion` ⟹ 截断文本只能塞进 `AbnormalFinish::Length(String)` ⟹ 续写必须能 match 出该变体 ⟹ `LlmClient::complete` 必须返回 `LlmProviderError`（包进 anyhow 就无法 downcast）⟹ 续写下沉到 `LlmClient`，重试层必须区分 Truncated 与可重试错误。

## §1 错误类型定义

位置：`server/src/modules/translation/providers/mod.rs`（覆盖现有 `LlmProviderError` 雏形）。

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
            _ => false, // 序列化 / 解析 / 截断 / 超限 均不重试
        }
    }
}
```

**设计要点：**
- `RequestSerialize` 用 `#[from]`，provider 内 `serde_json::to_string(...)?` 自动转换；`ResponseParse` 用具名字段手动 `map_err`（携带 body 预览）。两个 `serde_json::Error` 不都挂 `#[from]`，避免 `From` 实现冲突。
- `Length(String)` 把已生成文本放子枚举变体内（而非外层），因为不同 reason 附带数据形态可能不同（`length` 有 partial text，未来 `content_filter` 可能没有）。
- `ContinuationExceeded` 是续写安全阀的异常出口，与 `AbnormalFinish` 语义不同（前者=续写超限失败，后者=可续写的正常截断）。

## §2 Provider 层改造

### `openai_chat.rs::complete`

签名：`async fn complete(&self, messages: &Vec<LlmMessage>) -> Result<String, LlmProviderError>`

5 类错误映射：

| # | 现状 | 改造后 |
|---|------|--------|
| 1 请求序列化 | `serde_json::to_string(...)?` | 不变，`?` 靠 `#[from]` 转 `RequestSerialize` |
| 2 `.send()` | `.map_err(\|e\| { trace; anyhow!(...) })?` | `.map_err(\|e\| { trace; LlmProviderError::Network(e) })?`（保留 error trace） |
| 3 HTTP 非 2xx | `return Err(anyhow!(...))` | `return Err(LlmProviderError::HttpStatus { status: status.as_u16(), body })`（保留 trace） |
| 4 `resp.text()` | `.map_err(\|e\| anyhow!(...))?` | `.await?` 靠 `#[from]` 转 `Network`（此处原本无 trace，简化） |
| 5 响应解析 | `.map_err(\|e\| { trace; anyhow!(... preview) })?` | `.map_err(\|e\| { trace; LlmProviderError::ResponseParse { source: e, body: preview.to_string() } })?`（保留 trace） |

`finish_reason` 匹配（替换 `openai_chat.rs:129-140` 现有的 `truncated` 布尔判断 + warn）：

```rust
let finish = choice.and_then(|c| c.finish_reason.as_deref());
let text = choice.map(|c| c.message.content.clone()).unwrap_or_default();

match finish {
    None | Some("stop") => Ok(text),
    Some("length") => Err(LlmProviderError::AbnormalFinish(AbnormalFinishReason::Length(text))),
    Some(other) => {
        // 本期不处理的其他 abnormal reason（如 content_filter）
        tracing::warn!(finish_reason = other, "unhandled abnormal finish_reason, returning text as-is");
        Ok(text) // 暂当正常返回；未来子枚举加变体 + 此处加分臂
    }
}
```

删除 `openai_chat.rs:155` 的 `Ok(LlmCompletion { text, truncated })` 与 `:134-140` 的 truncated warn 块（截断日志改由 LlmClient 续写循环统一打）。

### `providers/mod.rs::LlmProvider::complete`

```rust
pub async fn complete(&self, messages: &Vec<LlmMessage>) -> Result<String, LlmProviderError> {
    match self {
        LlmProvider::OpenAIChat(p) => p.complete(messages).await, // 类型一致，无需 ?
        LlmProvider::OpenAIResponses(_) => todo!("未实现responses接口的provider"),
    }
}
```

## §3 LlmClient 层改造（核心）

`LlmClient::complete` 升级为「限流 + 续写 + 智能重试」三合一，对外 `Result<String, LlmProviderError>`：

```rust
const MAX_CONTINUATION_CHARS: usize = 60_000; // 从 bootstrap_agent.rs 迁入

pub async fn complete(&self, messages: &Vec<LlmMessage>) -> Result<String, LlmProviderError> {
    let mut working = messages.to_vec();        // 续写要修改 history，克隆一份
    let mut accumulated = String::new();
    let mut attempts = 0u32;
    let mut delay = std::time::Duration::from_secs(1);

    loop {
        // 限流：每次 provider 调用（含续写轮）都重新获取 permit
        let _permit = self.limiter.as_ref().map(|l| l.acquire().await);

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
                working.push(LlmMessage::user(
                    "Your response was cut off due to output length limit. \
                     Continue from exactly where you left off. \
                     Do NOT restart from the beginning. Do NOT repeat what you already wrote.",
                ));
                continue; // 不递增 attempts
            }

            // 真错误 → 按 is_retryable 决定重试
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

**设计要点：**
- 续写与重试**计数分离**：续写不消耗 `attempts`（续写是正常分块继续，不是错误重试），靠 `MAX_CONTINUATION_CHARS` 防死循环。
- 续写轮次**保留限流**：每次 `provider.complete`（含续写）都 `acquire permit`，续写本质是一次新 API 调用，必须计入限流。
- 续写中途遇到可重试错误（如 Network）走 `Err(e)` 分支正常重试；`working` 已 push 的续写消息保留作为上下文（合理）。重试耗尽则 `return Err(e)`，accumulated 丢弃（错误情况，不完整文本不该返回）。
- `MAX_CONTINUATION_CHARS` 与续写提示词从 `bootstrap_agent.rs:12, 240-244` 迁入 `llm_client.rs`，成为通用能力（提示词不含 bootstrap 业务知识，对所有长输出调用者适用）。
- 未来新增 abnormal reason（如 `ContentFilter`）：在 §3 的主 match 加一个 `Err(AbnormalFinish(other)) => return Err(...)` 兜底臂即可，主 loop 骨架不动。

## §4 Bootstrap 层简化

`bootstrap_agent.rs`:

- **删除** `complete_with_continuation`（`:212-248`）整段方法。
- **删除** 模块级 `const MAX_CONTINUATION_CHARS`（`:12`），已迁入 `llm_client.rs`。
- `run_segment`（`:294`）调用点改为直接调 `LlmClient`：

```rust
// 改造前
let raw = self.complete_with_continuation(&llm_history).await?;
// 改造后（llm_client 内部已续写，raw 即完整文本）
let raw = self.llm_client.complete(&llm_history).await?;
```

`run_segment` 的 JSON 解析 retry 循环（针对 `parse_state` 失败的 `attempt_count` 循环）保持不变 —— 那是「解析失败重试」，与本次「LLM 调用层续写/重试」是不同层面。

## §5 删除 LlmCompletion

`providers/mod.rs:9-14` 的 `pub struct LlmCompletion { text, truncated }` 删除。所有 `Result<LlmCompletion>` 签名改为 `Result<String, LlmProviderError>`，`Ok(LlmCompletion { .. })` 改为 `Ok(text)`。`use` 处同步清理。

## 重试与 finish_reason 决策规则汇总

| 错误 / 状态 | is_retryable | LlmClient 行为 |
|-------------|-------------|---------------|
| `Network` | ✅ | 退避重试（≤ max_retries） |
| `HttpStatus` 5xx / 429 | ✅ | 退避重试 |
| `HttpStatus` 其他 4xx | ❌ | 立即抛出 |
| `RequestSerialize` | ❌ | 立即抛出 |
| `ResponseParse` | ❌ | 立即抛出（输入相同时 LLM 通常稳定返回同样的非法 JSON） |
| `AbnormalFinish(Length)` | — | 续写（不重试），超 `MAX_CONTINUATION_CHARS` 抛 `ContinuationExceeded` |
| `ContinuationExceeded` | ❌ | 立即抛出 |

## 测试策略

1. **`LlmProviderError` 单元测试** —— 各变体 `Display` 输出符合预期；`is_retryable()` 对 `Network` / `HttpStatus{500}` / `HttpStatus{429}` / `HttpStatus{400}` / `RequestSerialize` / `ResponseParse` 的返回值。
2. **`AbnormalFinishReason::Length` 构造** —— 验证携带 partial 文本。
3. **LlmClient 续写循环**（需轻量 mock） —— 注入测试专用 provider：第一次返 `Err(AbnormalFinish(Length("part1")))`、第二次返 `Ok("part2")`，断言 `complete` 返回 `"part1part2"`；再注入连续 `Length` 超过 `MAX_CONTINUATION_CHARS`，断言返回 `ContinuationExceeded`。
   - 实现方式：`LlmProvider` 已是 enum，测试可加一个 `TestStub` 变体或通过 trait 抽象注入预设响应序列。具体手段由实现阶段决定，本 spec 不锁死。

## 文件变更清单

| 文件 | 操作 | 说明 |
|------|------|------|
| `providers/mod.rs` | 修改 | 重定义 `LlmProviderError`（+ `AbnormalFinishReason` + `is_retryable`）；删除 `LlmCompletion`；`LlmProvider::complete` 签名改 `Result<String, LlmProviderError>` |
| `providers/openai_chat.rs` | 修改 | `complete` 签名改；5 类错误映射；`finish_reason` 分支匹配；删除 truncated 布尔逻辑 |
| `llm_client.rs` | 修改 | `complete` 签名改 `Result<String, LlmProviderError>`；续写下沉 + 智能重试；迁入 `MAX_CONTINUATION_CHARS` 与续写提示词 |
| `premium/bootstrap/bootstrap_agent.rs` | 修改 | 删除 `complete_with_continuation` 与 `MAX_CONTINUATION_CHARS`；`run_segment` 改直接调 `llm_client.complete` |

**不涉及**：`openai_responses.rs`（保持 `todo!()`）、`jobs.rs`、`service.rs`、`cache.rs`、`events.rs`、前端。

## 不在范围内（未来扩展）

- `AbnormalFinishReason::ContentFilter` —— 下一期候选。优先级取决于实际 provider：OpenAI / Azure 官方 filter 会在敏感小说内容上触发，国产 provider 通常改在 HTTP 层报错（被 `HttpStatus` 接住）而不返回 `content_filter`。实现时在子枚举加变体 + `openai_chat` finish_reason 分臂 + `LlmClient` 主 match 加兜底臂，三层改动点已为本期结构预留。
- `is_retryable()` 对 `ResponseParse` 的策略调整（若实践中发现 LLM 偶发胡说值得重试）。
- `MAX_CONTINUATION_CHARS` 配置化（当前 const，未来可挂到 `[llm]` 配置段）。
