use serde::{Deserialize, Serialize};

use super::providers::{AbnormalFinishReason, LlmProvider, LlmProviderError};
use super::rate_limiter::LlmRateLimiter;
use crate::config::{LlmProviderConfig, ProviderKind};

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
            extra_param: None,
        };

        let model_config = provider_config.as_ref().models.get(model_id);

        if let Some(config) = model_config {
            instance.extra_param = Some(config.extra_params.clone());
        }
        instance
    }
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
    pub segment_size: usize,
}

impl LlmClient {
    pub fn with_provider(cfg: impl AsRef<LlmProviderConfig>, model_id: &str) -> Self {
        let limiter = Self::build_limiter(&cfg);
        let segment_size = cfg.as_ref().segment_size;
        let request_config = LlmClientRequestConfig::with_provider_config(model_id, cfg);
        Self {
            provider: LlmProvider::build(request_config),
            limiter,
            max_retries: 3,
            segment_size,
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


    /// 发送请求到 LLM，自动处理限流、续写、重试。
    ///
    /// **会修改 `messages`**：续写时直接向其 push assistant/user 消息（零 clone）。
    /// - **Ok 成功**：`truncate` 回调用前的长度，清理续写消息，上层拿到的 messages 与调用前一致。
    /// - **Err 失败**（重试耗尽 / 续写超限）：**不清理**，保留续写消息交上层 agent 决断。
    ///
    /// - 续写：provider 返回 `AbnormalFinish(Length)` 时，push 续写消息并重新请求，
    ///   直到拿到完整文本。受双上限约束：轮次超 `MAX_CONTINUATION_ROUNDS` 抛
    ///   `ContinuationRoundsExceeded`，累积长度超 `MAX_CONTINUATION_CHARS` 抛
    ///   `ContinuationExceeded`。续写不消耗重试计数。
    /// - 重试：其他错误按 `is_retryable()` 决定是否退避重试（≤ max_retries）。
    /// - 退避：`delay` 在单次 `complete()` 调用内单调递增（指数退避），不因续写而重置；
    ///   续写与重试共享同一条退避时间线。
    pub async fn complete(
        &self,
        messages: &mut Vec<LlmMessage>,
    ) -> Result<String, LlmProviderError> {
        // 直接在调用方的 messages 上续写（push），完全不 clone。
        // 仅 Ok 成功时 truncate 回 initial_len；Err 路径保留续写消息交上层决断。
        let initial_len = messages.len();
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

            match self.provider.complete(messages).await {
                Ok(text) => {
                    accumulated.push_str(&text);
                    // 成功：清理续写期间追加的消息，messages 恢复到调用前状态
                    messages.truncate(initial_len);
                    return Ok(accumulated);
                }

                // 截断 → 续写（直接 push 到 messages，不 clone；独立于重试计数）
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
                        "LLM response truncated (finish_reason=length), requesting continuation"
                    );
                    messages.push(LlmMessage::assistant(part));
                    messages.push(LlmMessage::user(CONTINUATION_PROMPT));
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
                    tracing::warn!(
                        accumulated_chars = accumulated.chars().count(),
                        error = %e,
                        "LLM complete exhausted retries, accumulated text discarded"
                    );
                    return Err(e);
                }
            }
        }
    }
}
