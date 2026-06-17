use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::providers::LlmProvider;
use super::rate_limiter::LlmRateLimiter;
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

pub struct LlmClientRequestConfig<'a> {
    pub api_key: &'a str,
    pub base_url: &'a str,
    pub model_id: &'a str,
    pub request_extra_param: Option<&'a serde_json::Value>,
}

impl<'a> LlmClientRequestConfig<'a> {
    pub fn with_provider_config(model_id: &'a str, provider_config: &'a LlmProviderConfig) -> Self {
        let mut instance = LlmClientRequestConfig {
            api_key: &provider_config.api_key,
            base_url: &provider_config.base_url,
            model_id,
            request_extra_param: None,
        };

        let model_config = provider_config.models.get(model_id);

        if let Some(config) = model_config {
            instance.request_extra_param = Some(&config.extra_params);
        }
        instance
    } 
}

/// LLM 请求：message history + provider 差异参数
#[derive(Debug, Clone)]
pub struct LlmRequest<'a> {
    pub messages: &'a Vec<LlmMessage>,
    pub extra_params: Option<&'a serde_json::Value>,
}

impl<'a> LlmRequest<'a> {
    pub fn new(messages: &'a Vec<LlmMessage>, extra_params: Option<&'a serde_json::Value>) -> Self {
        Self {
            messages,
            extra_params,
        }
    }
}

/// 统一的 LLM 调用客户端。
///
/// 封装 provider、限流、重试逻辑，对外只暴露 `complete()` 方法。
/// 限流器由 provider 配置驱动，未配置则不限流。
/// 不实现 Clone，通过 `Arc<LlmClient>` 共享。
pub struct LlmClient {
    provider: LlmProvider,
    model: String,
    limiter: Option<std::sync::Arc<LlmRateLimiter>>,
    max_retries: u32,
    /// bootstrap 单次调用参考文本大小（scalar 数）
    pub segment_size: usize,
}

impl LlmClient {
    /// 从 provider 配置创建客户端，根据配置自动创建限流器
    pub fn from_provider_config(cfg: &LlmProviderConfig) -> Self {
        let limiter = Self::build_limiter(cfg);
        Self {
            provider: LlmProvider::build(cfg),
            model: cfg.default_model.clone(),
            limiter,
            max_retries: 3,
            segment_size: cfg.segment_size,
        }
    }

    /// 创建一个使用不同 provider 的新客户端，各自独立限流
    pub fn with_provider(&self, cfg: &LlmProviderConfig) -> Self {
        let limiter = Self::build_limiter(cfg);
        Self {
            provider: LlmProvider::build(cfg),
            model: cfg.default_model.clone(),
            limiter,
            max_retries: self.max_retries,
            segment_size: cfg.segment_size,
        }
    }

    /// 根据 provider 配置构建限流器，任一参数缺失则返回 None（不限流）
    fn build_limiter(cfg: &LlmProviderConfig) -> Option<std::sync::Arc<LlmRateLimiter>> {
        let per_min = cfg.rate_limit_per_min?;
        let max_conc = cfg.max_concurrency.unwrap_or(per_min) as usize;
        // burst 直接用 max_concurrency，信号量已经约束了并发上限
        Some(std::sync::Arc::new(LlmRateLimiter::new(
            max_conc as u32,
            per_min,
            max_conc,
        )))
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn provider_name(&self) -> &str {
        self.provider.name()
    }

    /// 发送请求到 LLM，自动处理限流和重试
    pub async fn complete(&self, request: &LlmRequest<'_>) -> Result<String> {
        let mut attempts = 0u32;
        let mut delay = std::time::Duration::from_secs(1);

        loop {
            // 有限流器则获取许可，否则直接放行
            let _permit = match &self.limiter {
                Some(lim) => Some(lim.acquire().await),
                None => None,
            };
            match self.provider.complete(request, &self.model).await {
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
