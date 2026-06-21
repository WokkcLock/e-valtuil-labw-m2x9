# LlmClient response_format 支持与降级兜底重构 设计

> 分支: `feat/trucate-continue`
> 目标: 让 `LlmClient` 支持 `response_format`（json_schema strict）结构化输出，strict 被截断时透明降级到续写兜底；同时让 agent 能定制 `extra_param`；请求参数结构体化并用生命周期避免 clone history。

## 背景与动机

1. **bootstrap 想要格式保证**：当前 bootstrap 把 JSON Schema 塞进 system prompt + 靠 `parse_state` 严格校验 + retry 保证输出合规。`response_format=json_schema`（strict）能在解码层强制合规，可退休一大段防御文案与 parse retry。
2. **strict 与续写的死结**：strict 模式下 `max_tokens` 截断 = 残缺 JSON，且 strict 强制每次输出完整 JSON → 续写机制（拼接片段）失效。已实测确证（doubao-seed-2-0-lite-260428，max_tokens=200 → unterminated string）。
3. **解法**：strict 与续写「不同框」。strict 一次性尝试，截断则**换轨道**到无 response_format 的续写兜底，而非在 strict 内续写。
4. **extra_param 灵活性**：当前 extra_param 只从 config 读，不同 agent 无法定制（如 temperature、reasoning effort）。
5. **请求参数复杂度**：重构后 complete 要携带 history / 两套 system / schema / extra_param / response_format，需结构体化；history 要避免 clone（续写累积可能很长），用生命周期借用。

## 已确认的核心决策

1. **两阶段兜底，client 透明**：Phase 1 strict 尝试 → 截断则 Phase 2 续写兜底。agent 只看到最终 Ok/Err，不感知降级（靠 client warn 日志观测）。
2. **client 无状态**：每次 `complete` 独立从 strict 开始，不记忆「上次降过级」。避免全局标志并发污染 + 不引入任务级 session。strict 截断罕见（max_tokens 够大）时，重复浪费可接受。
3. **两套 system prompt，agent 提供**：`system`（strict 用，精简无 schema）+ `fallback_system`（降级用，含 schema + 防御文案）。提示词构造完全归 agent，client 不碰。
4. **schema 单一来源，不双重**：strict 时 schema 只在 response_format；降级时 schema 已在 `fallback_system`。两套 prompt 各自包含所需内容，client 不动态注入。
5. **history 共享 + system 分离**：provider 签名从 `complete(messages: &Vec)`（system 藏在 messages[0]）改为 `execute(system: &str, history: &mut Vec, cfg)`，system 按 Phase 切换，history 一份不 clone。
6. **extra_param 双源 shallow merge**：config 的 model extra_params 为 base，agent overlay 覆盖同名字段（复用 `json_value_merge`）。
7. **config 声明 response_format 等级**：model 配置加 tier 字段（none/json_object/json_schema，默认 none）= 该 model 能力上限。
8. **请求结构体两层**：`LlmRequest<'a>`（agent→client，意图，带生命周期）+ `ProviderExecConfig<'a>`（client→provider，执行，借用）。生命周期只活在 `LlmRequest`/`ProviderExecConfig` 层，不污染 provider 内部。
9. **schema 缓存（方案 A）**：`BootStrapAgent` 启动时 `schema_for!` 生成 schema 一次并缓存，所有 `run_segment` 复用。`fallback_system` 保持 `Option<&'a str>`（提前构造）—— 因 schema 缓存后 fallback prompt 构造只剩廉价 `format!`，strict 成功时浪费可接受，不引入惰性闭包的复杂度。

## 非目标

- 不改翻译（非结构化）核心流程，仅让它兼容新 `complete` 接口（无 schema，走续写）。
- 不引入任务级 session / 跨调用状态（client 无状态）。
- 不实现 `openai_responses` provider。
- **本期 strict 仅用 json_schema 档**：json_object 档在 config 声明，但续写路径不用它（json_object + 续写会冲突，同 strict 问题），留作未来「不续写的单次结构化」场景扩展。

---

## §1 config：response_format 等级声明

新增枚举（`config.rs`）：

```rust
/// model 支持的 response_format 能力上限。默认 None（不支持）。
/// 本期 strict 仅在 JsonSchema 档触发；JsonObject 档声明但续写路径不使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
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

`LlmModelConfig` 与 `RawModelConfig` 新增字段：

```rust
pub struct LlmModelConfig {
    pub extra_params: serde_json::Value,
    pub segment_size: Option<usize>,
    pub response_format: ResponseFormatTier, // 新增，默认 None
}
```

TOML 用法：

```toml
[providers.ark.models."doubao-seed-2-0-lite-260428"]
segment_size = 20000
response_format = "json_schema"   # none | json_object | json_schema（缺省 = none）
```

## §2 extra_param 双源合并

合并发生在 `LlmClient::complete` 内部，**每次调用合并一次**（agent overlay 是 per-call 的）：

```rust
// config 的 model extra_params 为 base；agent overlay 覆盖同名字段（shallow merge）
let mut merged_extra = self.config_extra_params.clone();      // base：config 层
if let Some(overlay) = request.extra_param_overlay {
    json_value_merge(&mut merged_extra, overlay);             // agent 覆盖同名顶层 key
}
```

- 复用现有 `utils::json_helper::json_value_merge`（shallow：顶层 key 覆盖，不递归嵌套）。
- **response_format 不进 extra_param**：它由 `ProviderExecConfig` 按 tier+schema 构造，避免与 extra_param 冲突。若用户在 config extra_params 误写 response_format，会被 ProviderExecConfig 的构造覆盖（provider 构造时最后写入 response_format）。

## §3 `LlmRequest<'a>`（agent → client，意图层）

```rust
/// 一次 LLM 调用的完整意图。生命周期 'a 绑定 agent 作用域内的数据，零 clone。
///
/// - history：user/assistant 对话（不含 system）；续写时 push 到它，成功后 truncate 清理。
/// - system：主 system prompt。结构化 strict 时作为 strict prompt（精简，无 schema）；
///           非结构化（翻译）时作为唯一 system。
/// - fallback_system：降级 system（含 schema + 防御文案）。提供则启用 Phase 2 兜底；
///                     None 则 strict 失败直接 Err（不降级）。
/// - schema：结构化意图。提供且 model tier>=JsonSchema 时触发 Phase 1 strict；
///           None 表示非结构化（纯续写，如翻译）。
pub struct LlmRequest<'a> {
    pub history: &'a mut Vec<LlmMessage>,
    pub system: &'a str,
    pub fallback_system: Option<&'a str>,
    pub schema: Option<&'a serde_json::Value>,
    pub extra_param_overlay: Option<&'a serde_json::Value>,
}
```

**用法矩阵**（agent 通过字段组合表达意图）：

| 场景 | schema | fallback_system | 行为 |
|------|--------|-----------------|------|
| 翻译（非结构化） | None | None | 用 system 走续写 |
| bootstrap（结构化 + 兜底） | Some | Some | Phase 1 strict，截断 Phase 2 fallback 续写 |
| 结构化 无兜底 | Some | None | Phase 1 strict，截断直接 Err |

## §4 `ProviderExecConfig<'a>`（client → provider，执行层）

```rust
/// 一次 provider 请求的执行配置。client 按 Phase 构造，借用 LlmRequest 的数据。
pub struct ProviderExecConfig<'a> {
    pub response_format: ResponseFormatSpec<'a>,
    pub extra_params: &'a serde_json::Value, // 合并后的（config ⊕ agent）
}

/// response_format 的具体形态。Phase 1 用 JsonSchema；Phase 2 续写用 None。
pub enum ResponseFormatSpec<'a> {
    None,
    JsonObject,
    JsonSchema { schema: &'a serde_json::Value }, // 借用 LlmRequest.schema，不 clone
}
```

## §5 provider 分级构造（`OpenAIChatProvider::execute`）

签名从 `complete(messages: &Vec)` 改为分离 system + history：

```rust
async fn execute(
    &self,
    system: &str,
    history: &mut Vec<LlmMessage>,
    cfg: &ProviderExecConfig<'_>,
) -> Result<String, LlmProviderError>
```

请求体构造要点（**history 零 clone**）：

```rust
// system 每次现造（clone 的只是 system 字符串，几千字，廉价）
let system_msg = LlmMessage::system(system);
// 用引用迭代器拼接 [system, ...history]，不 clone history 内容
let msgs: Vec<&LlmMessage> = std::iter::once(&system_msg).chain(history.iter()).collect();

let mut body = json!({ "model": ..., "messages": msgs });
// response_format 按 cfg 分级
match &cfg.response_format {
    ResponseFormatSpec::None => {}
    ResponseFormatSpec::JsonObject => {
        body["response_format"] = json!({ "type": "json_object" });
    }
    ResponseFormatSpec::JsonSchema { schema } => {
        // name 取自 schema 的 title（schemars 生成的 schema 含 title，如 "BootstrapState"），
        // 缺失时回退通用名。OpenAI json_schema 要求 name 必填。
        let name = schema.get("title").and_then(|t| t.as_str()).unwrap_or("output");
        body["response_format"] = json!({
            "type": "json_schema",
            "json_schema": { "name": name, "strict": true, "schema": schema }
        });
    }
}
// extra_params merge（不含 response_format，已上方处理）
json_value_merge(&mut body, cfg.extra_params);
```

`finish_reason` 判定与错误映射沿用现有（length → `AbnormalFinish(Length)`）。`LlmProvider::execute` 分发枚举同步改签名。

## §6 `LlmClient::complete` 兜底控制流（核心）

```rust
pub async fn complete<'a>(
    &self,
    request: LlmRequest<'a>,
) -> Result<String, LlmProviderError> {
    // ── extra_param 合并（每次调用合并一次）──
    let mut merged_extra = self.config_extra_params.clone();
    if let Some(overlay) = request.extra_param_overlay {
        json_value_merge(&mut merged_extra, overlay);
    }

    // ── Phase 1: strict 尝试（仅当 agent 给了 schema 且 model 声明支持 json_schema）──
    // strict 截断不可恢复续写，所以 Phase 1 只发一次，截断就换轨道，不在此续写。
    let can_strict = request.schema.is_some() && self.response_format_tier == ResponseFormatTier::JsonSchema;
    if can_strict {
        let cfg = ProviderExecConfig {
            response_format: ResponseFormatSpec::JsonSchema {
                schema: request.schema.unwrap(),
            },
            extra_params: &merged_extra,
        };
        match self.provider.execute(request.system, request.history, &cfg).await {
            Ok(text) => {
                // Phase 1 不修改 history（strict 一次性请求，不 push 续写消息），直接返回
                return Ok(text);
            }
            // strict 截断 = 残缺 JSON，丢弃残片，进 Phase 2（绝不在 strict 内续写）
            Err(LlmProviderError::AbnormalFinish(AbnormalFinishReason::Length(_))) => {
                tracing::warn!("strict json_schema response truncated, falling back to continuation mode");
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

    // 续写循环（复用现有逻辑：push assistant/user、轮次+长度双上限、Ok 时 truncate）
    let initial_len = request.history.len();
    let mut accumulated = String::new();
    let mut attempts = 0u32;
    let mut delay = std::time::Duration::from_secs(1);
    let mut continuation_rounds = 0usize;

    loop {
        let _permit = self.limiter.as_ref().map(|l| l.acquire().await);
        match self.provider.execute(system, request.history, &cfg).await {
            Ok(text) => {
                accumulated.push_str(&text);
                request.history.truncate(initial_len); // 清理续写消息，agent 拿到干净 history
                return Ok(accumulated);
            }
            Err(LlmProviderError::AbnormalFinish(AbnormalFinishReason::Length(part))) => {
                accumulated.push_str(&part);
                continuation_rounds += 1;
                if continuation_rounds > MAX_CONTINUATION_ROUNDS {
                    return Err(LlmProviderError::ContinuationRoundsExceeded(MAX_CONTINUATION_ROUNDS));
                }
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
            Err(e) => {
                if e.is_retryable() && attempts < self.max_retries {
                    attempts += 1;
                    tracing::warn!(attempt = attempts, error = %e, delay_ms = delay.as_millis(), "retrying");
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                    continue;
                }
                tracing::warn!(error = %e, "exhausted retries");
                return Err(e); // Err 不清理 history，交 agent 决断
            }
        }
    }
}
```

**控制流注释要点**（代码中保留）：
- Phase 1 `can_strict` 同时要求 `schema.is_some()` 且 `tier == JsonSchema`（本期只认 json_schema 档）。
- Phase 1 截断 **不续写**，直接 fall-through 到 Phase 2（换轨道）。
- Phase 2 `response_format` 恒 None（续写与 response_format 冲突）。
- Phase 2 system 用 `fallback_system`（含 schema）或主 system（非结构化）。
- 续写循环逻辑与现有完全一致，仅 `provider.complete` → `provider.execute` + `cfg`。

## §7 `LlmClient` 字段调整

`LlmClient` 新增持有当前 model 的 response_format tier（用于 `can_strict` 判断）：

```rust
pub struct LlmClient {
    provider: LlmProvider,
    limiter: Option<std::sync::Arc<LlmRateLimiter>>,
    max_retries: u32,
    pub segment_size: usize,
    config_extra_params: serde_json::Value,   // 新增：当前 model 的 config extra_params（合并 base）
    response_format_tier: ResponseFormatTier,  // 新增：当前 model 的 response_format 能力
}
```

`with_provider` / `with_provider_default_model` 构造时从 `LlmModelConfig` 读出 `extra_params` 与 `response_format` 填入。

## §8 bootstrap 配合改动

**schema 缓存（方案 A）**：`BootStrapAgent` 启动时 `schemars::schema_for!(BootstrapState)` 生成 schema 一次，缓存为字段，所有 `run_segment` 复用 —— 避免每次 run_segment 重复 `schema_for!`（运行时类型反射，较贵）。fallback prompt 构造只剩 `to_string_pretty`（缓存 schema）+ `format!`，廉价。

`build_system_prompt` 拆成两套（agent 提供，client 不碰）：

- `build_system_prompt_strict(target_lang)`：任务 + 字段说明，**不含** JSON Schema 文本、不含防御文案（strict 强制合规，不需要）。
- `build_system_prompt_fallback(target_lang, schema)`：任务 + 字段说明 + **完整 JSON Schema**（`schema` 参数 pretty 序列化）+ 防御文案（FORBIDDEN keys / DO NOT wrap 等），即当前 `build_system_prompt` 内容。接收缓存的 schema 参数，不再内部 `schema_for!`。

`BootStrapAgent` 结构与 `run_segment` 用法：

```rust
pub struct BootStrapAgent {
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
    schema: serde_json::Value, // 新增：启动时缓存，所有 run_segment 复用
}

impl BootStrapAgent {
    pub fn new(llm_client: Arc<LlmClient>, config: Arc<Config>) -> Self {
        // schema_for! 只在此执行一次（运行时反射，昂贵）
        let schema = serde_json::to_value(schemars::schema_for!(BootstrapState))
            .expect("BootstrapState schema serialization failed");
        Self { llm_client, config, schema }
    }
}

// run_segment 内：
let strict_prompt = build_system_prompt_strict(&self.config.translation_target_language);
let fallback_prompt = build_system_prompt_fallback(&self.config.translation_target_language, &self.schema);
let request = LlmRequest {
    history: &mut llm_history,
    system: &strict_prompt,                  // 精简（无 schema）
    fallback_system: Some(&fallback_prompt), // 含 schema + 防御，启用兜底
    schema: Some(&self.schema),              // 缓存的 schema（response_format 用）
    extra_param_overlay: None,
};
let raw = self.llm_client.complete(request).await?;
```

`complete` 返回 `Result<String, LlmProviderError>`，run_segment 用 `?` 靠 anyhow blanket From 转。

## 测试策略

1. **`ResponseFormatTier` serde**：TOML `none/json_object/json_schema` 正确反序列化，缺省 = none。
2. **extra_param 合并**：config `{temperature:1.0}` + agent overlay `{temperature:0.5}` → `{temperature:0.5}`；config 字段保留。
3. **`LlmClient::complete` 控制流**（需 mock provider，或测试专用 provider stub）：
   - 非结构化（schema None）：走续写，不触发 strict。
   - 结构化 + tier=JsonSchema：Phase 1 strict Ok → 返回，不进 Phase 2。
   - strict 截断 + fallback：Phase 2 用 fallback_system 续写。
   - strict 截断 + 无 fallback：直接 Err。
   - tier=None/JsonObject：跳过 Phase 1，直接续写。
4. **端到端**（真实 doubao，手动）：bootstrap 用 strict，正常章节一次成功；压小 max_tokens 触发降级，观察续写恢复。

## 文件变更清单

| 文件 | 操作 | 说明 |
|------|------|------|
| `config.rs` | 修改 | 新增 `ResponseFormatTier` 枚举；`LlmModelConfig`/`RawModelConfig` 加 `response_format` 字段 |
| `providers/mod.rs` | 修改 | `LlmProvider::execute` 签名（system/history/cfg 分离）；新增 `ProviderExecConfig`/`ResponseFormatSpec` |
| `providers/openai_chat.rs` | 修改 | `complete` → `execute`（system/history/cfg），分级构造 response_format，引用拼接 messages 不 clone history |
| `llm_client.rs` | 修改 | 新增 `LlmRequest<'a>`；`LlmClient` 加 `config_extra_params`/`response_format_tier` 字段；`complete` 改两阶段兜底控制流 |
| `premium/bootstrap/bootstrap_agent.rs` | 修改 | `build_system_prompt` 拆 strict/fallback 两套；`run_segment` 构造 `LlmRequest` |

**不涉及**：`openai_responses.rs`、`jobs.rs`、`service.rs`、cache/events、前端。

## 不在范围内（未来扩展）

- **任务级 session 记忆降级**：若实测 strict 截断频繁，引入 session 让同任务后续调用跳过 strict。
- **json_object 档的实际使用**：本期 strict 仅 json_schema；json_object 档可用于未来「不续写的单次结构化」场景。
- **agent 自定义降级策略**：当前 client 透明兜底；若未来 agent 需自定义，再加 `complete_strict_only` 入口。
