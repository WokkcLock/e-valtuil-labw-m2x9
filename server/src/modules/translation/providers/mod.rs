pub mod openai_chat;
pub mod openai_responses;

use anyhow::Result;
use crate::config::{LlmProviderConfig, ProviderKind};
use crate::modules::translation::llm_client::LlmRequest;

/// 运行时 LLM 后端实例枚举
pub enum LlmProvider {
    OpenAIChat(openai_chat::OpenAIChatProvider),
    OpenAIResponses(openai_responses::OpenAIResponsesProvider),
}

impl LlmProvider {
    pub async fn complete(&self, request: LlmRequest, model: &str) -> Result<String> {
        match self {
            LlmProvider::OpenAIChat(p) => p.complete(request, model).await,
            LlmProvider::OpenAIResponses(p) => p.complete(request, model).await,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            LlmProvider::OpenAIChat(_) => "openai_chat",
            LlmProvider::OpenAIResponses(_) => "openai_responses",
        }
    }

    pub fn build(cfg: &LlmProviderConfig) -> Self {
        match cfg.kind {
            ProviderKind::OpenaiChat => LlmProvider::OpenAIChat(
                openai_chat::OpenAIChatProvider::new(
                    &cfg.api_key,
                    &cfg.base_url,
                    cfg.timeout_seconds,
                ),
            ),
            ProviderKind::OpenaiResponses => LlmProvider::OpenAIResponses(
                openai_responses::OpenAIResponsesProvider::new(
                    &cfg.api_key,
                    &cfg.base_url,
                    cfg.timeout_seconds,
                ),
            ),
        }
    }
}
