use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::providers::LlmProvider;
use super::rate_limiter::SharedLlmRateLimiter;
use crate::config::LlmProviderConfig;

/// 消息角色
#[derive(Debug, Clone, Serialize, Deserialize)]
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
        Self { role: MessageRole::System, content: content.into() }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self { role: MessageRole::User, content: content.into() }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self { role: MessageRole::Assistant, content: content.into() }
    }
}

/// LLM 请求：message history + provider 差异参数
#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub messages: Vec<LlmMessage>,
    pub extra_params: serde_json::Value,
}

impl LlmRequest {
    pub fn new(messages: Vec<LlmMessage>) -> Self {
        Self { messages, extra_params: serde_json::json!({}) }
    }
}

/// 统一的 LLM 调用客户端。
///
/// 封装 provider、限流、重试逻辑，对外只暴露 `complete()` 方法。
/// 不实现 Clone，通过 `Arc<LlmClient>` 共享。
pub struct LlmClient {
    provider: LlmProvider,
    model: String,
    limiter: SharedLlmRateLimiter,
    max_retries: u32,
    /// bootstrap 单次调用参考文本大小（scalar 数）
    pub segment_size: usize,
}

impl LlmClient {
    /// 从 provider 配置创建客户端
    pub fn from_provider_config(
        cfg: &LlmProviderConfig,
        limiter: SharedLlmRateLimiter,
    ) -> Self {
        Self {
            provider: LlmProvider::build(cfg),
            model: cfg.default_model.clone(),
            limiter,
            max_retries: 3,
            segment_size: cfg.segment_size,
        }
    }

    /// 创建一个使用不同 provider 的新客户端，共享限流器
    pub fn with_provider(&self, cfg: &LlmProviderConfig) -> Self {
        Self {
            provider: LlmProvider::build(cfg),
            model: cfg.default_model.clone(),
            limiter: self.limiter.clone(),
            max_retries: self.max_retries,
            segment_size: cfg.segment_size,
        }
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn provider_name(&self) -> &str {
        self.provider.name()
    }

    /// 发送请求到 LLM，自动处理限流和重试
    pub async fn complete(&self, request: &LlmRequest) -> Result<String> {
        let mut attempts = 0u32;
        let mut delay = std::time::Duration::from_secs(1);

        loop {
            let _permit = self.limiter.acquire().await;
            match self.provider.complete(request.clone(), &self.model).await {
                Ok(text) => return Ok(text),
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
