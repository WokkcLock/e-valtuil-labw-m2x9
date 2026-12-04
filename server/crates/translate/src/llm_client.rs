use serde::{Deserialize, Serialize};

use super::providers::{
    AbnormalFinishReason, LlmProvider, LlmProviderError, ProviderExecConfig, ResponseFormatSpec,
};
use super::rate_limiter::LlmRateLimiter;
use common::config::{LlmProviderConfig, ProviderKind, ResponseFormatTier};
use common::utils::json_helper::json_value_merge;

/// 续写累积长度安全上限，防止 LLM 因持续 finish_reason=length 而死循环。
const MAX_CONTINUATION_CHARS: usize = 60_000;

/// 续写轮次上限，防止 LLM 反复触发 length 而无限续写。
const MAX_CONTINUATION_ROUNDS: usize = 10;

/// 续写提示词（通用化，不假设输出是 JSON）。
const CONTINUATION_PROMPT: &str = "Your previous response was truncated mid-output. \
     Continue by outputting ONLY the text that comes immediately AFTER your last character. \
     Do NOT restart from the beginning. Do NOT re-output any opening delimiter, header, or already-produced content. \
     Begin mid-sentence or mid-value exactly where you stopped — your first token must be the direct continuation of the truncated text.";

/// 消息角色
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    System,
    User,
    Assistant,
}

/// LLM 消息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmMessage {
    pub role: MessageRole,
    pub content: String,
}

impl LlmMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            content: content.into(),
        }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: content.into(),
        }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: content.into(),
        }
    }
}

/// 降低心智负担, 使用clone而非引入生命周期
pub struct LlmClientRequestConfig {
    pub req_type: ProviderKind,
    pub api_key: String,
    pub base_url: String, 
    pub model_id: String,
    pub timeout_secs: u64,
    /// 是否启用流式（SSE）响应，规避代理层 524 超时。
    pub stream: bool,
    pub extra_param: Option<serde_json::Value>,
}

impl LlmClientRequestConfig {
    pub fn with_provider_config(model_id: &str, provider_config: impl AsRef<LlmProviderConfig>) -> Self {
        let mut instance = LlmClientRequestConfig {
            req_type: provider_config.as_ref().kind,
            api_key: provider_config.as_ref().api_key.clone(),
            base_url: provider_config.as_ref().base_url.clone(),
            model_id: model_id.to_string(),
            timeout_secs: provider_config.as_ref().timeout_seconds,
            stream: provider_config.as_ref().stream,
            extra_param: None,
        };

        let model_config = provider_config.as_ref().models.get(model_id);

        if let Some(config) = model_config {
            instance.extra_param = Some(config.extra_params.clone());
        }
        instance
    }
}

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

/// 统一的 LLM 调用客户端。
///
/// 封装 provider、限流、重试逻辑，对外只暴露 `complete()` 方法。
/// 限流器由 provider 配置驱动，未配置则不限流。
/// 不实现 Clone，通过 `Arc<LlmClient>` 共享。
pub struct LlmClient {
    provider: LlmProvider,
    limiter: Option<std::sync::Arc<LlmRateLimiter>>,
    max_retries: u32,
    /// bootstrap 单次调用参考文本大小（scalar 数）
    pub bootstrap_segment_size: usize,
    /// 翻译段大小（scalar 数）。effective 值：model 级 → provider 级 → 默认 10000
    pub translation_segment_size: usize,
    /// 当前 model 的 config extra_params（extra_param 合并的 base）
    config_extra_params: serde_json::Value,
    /// 当前 model 的 response_format 能力（判断能否 Phase 1 strict）
    response_format_tier: ResponseFormatTier,
}

impl LlmClient {
    pub fn with_provider(cfg: impl AsRef<LlmProviderConfig>, model_id: &str) -> Self {
        let limiter = Self::build_limiter(&cfg);
        let bootstrap_segment_size = cfg.as_ref().bootstrap_segment_size;
        let request_config = LlmClientRequestConfig::with_provider_config(model_id, &cfg);
        // 从 model config 读 extra_params（合并 base）与 response_format tier
        let model_cfg = cfg.as_ref().models.get(model_id);
        let config_extra_params = model_cfg
            .map(|m| m.extra_params.clone())
            .unwrap_or_else(|| serde_json::json!({}));
        let response_format_tier = model_cfg
            .map(|m| m.response_format)
            .unwrap_or_default();
        // 翻译段大小三层 fallback：model 级 → provider 级（→ 默认 10000）
        let translation_segment_size = model_cfg
            .and_then(|m| m.translation_segment_size)
            .unwrap_or(cfg.as_ref().translation_segment_size);
        Self {
            provider: LlmProvider::build(request_config),
            limiter,
            max_retries: 3,
            bootstrap_segment_size,
            translation_segment_size,
            config_extra_params,
            response_format_tier,
        }
    }

    /// 从 provider 配置创建客户端，根据配置自动创建限流器
    pub fn with_provider_default_model(cfg: impl AsRef<LlmProviderConfig>) -> Self {
        let cfg_clone = cfg.as_ref().clone();
        let default_model = &cfg_clone.default_model;
        Self::with_provider(cfg, default_model) 
    }

    /// 根据 provider 配置构建限流器，任一参数缺失则返回 None（不限流）
    fn build_limiter(cfg: impl AsRef<LlmProviderConfig>) -> Option<std::sync::Arc<LlmRateLimiter>> {
        let per_min = cfg.as_ref().rate_limit_per_min?;
        let max_conc = cfg.as_ref().max_concurrency.unwrap_or(per_min) as usize;
        // burst 直接用 max_concurrency，信号量已经约束了并发上限
        Some(std::sync::Arc::new(LlmRateLimiter::new(
            max_conc as u32,
            per_min,
            max_conc,
        )))
    }


    /// 带 network retry 的 execute 包装（传输层关注点）。
    /// provider.execute 返回可重试错误（Network/5xx/429）→ 指数退避后重发；不可重试错误立即返回。
    /// 下沉至此使所有 agent（bootstrap / translate / ...）自动获得抖动容错，无需各自实现。
    /// 退避必须 sleep：代理瞬时熔断有窗口期，立即重试会撞同一窗口。
    async fn execute_with_retry<'a>(
        &self,
        system: &str,
        history: &Vec<LlmMessage>,
        cfg: &ProviderExecConfig<'a>,
    ) -> Result<String, LlmProviderError> {
        const MAX_NETWORK_RETRIES: usize = 4;
        let mut fails: usize = 0;
        loop {
            match self.provider.execute(system, history, cfg).await {
                Ok(s) => return Ok(s),
                Err(e) if e.is_retryable() => {
                    fails += 1;
                    if fails >= MAX_NETWORK_RETRIES {
                        return Err(e);
                    }
                    let backoff = 2u64.saturating_pow(fails as u32).min(30);
                    tracing::warn!(
                        network_fails = fails,
                        backoff_secs = backoff,
                        error = %e,
                        "LLM execute: retryable error, backing off"
                    );
                    tokio::time::sleep(std::time::Duration::from_secs(backoff)).await;
                }
                Err(e) => return Err(e),
            }
        }
    }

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

            // 下面使用了再借用技巧, &*request.history, 因为方法需要的是一个不可变引用，但是
            // request.history是一个可变引用, 通过再借用的方式进行降级
            match self
                .execute_with_retry(request.system, &*request.history, &cfg)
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

            match self.execute_with_retry(system, &*request.history, &cfg).await {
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
}
