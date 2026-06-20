use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::providers::{LlmCompletion, LlmProvider};
use super::rate_limiter::LlmRateLimiter;
use crate::config::{LlmProviderConfig, ProviderKind};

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


    /// 发送请求到 LLM，自动处理限流和重试
    pub async fn complete(&self, messages: &Vec<LlmMessage>) -> Result<LlmCompletion> {
        let mut attempts = 0u32;
        let mut delay = std::time::Duration::from_secs(1);

        loop {
            // 有限流器则获取许可，否则直接放行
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
