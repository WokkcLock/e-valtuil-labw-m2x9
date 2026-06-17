pub mod openai_chat;
pub mod openai_responses;

use crate::config::{LlmProviderConfig, ProviderKind};
use crate::modules::translation::llm_client::LlmRequest;
use anyhow::Result;
use serde::Deserialize;

/// OpenAI 兼容 API 返回的 token 用量
#[derive(Default, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: u32,
    #[serde(default)]
    pub completion_tokens: u32,
    #[serde(default)]
    pub total_tokens: u32,
    #[serde(default)]
    pub prompt_tokens_details: PromptTokensDetails,
    #[serde(default)]
    pub completion_tokens_details: CompletionTokensDetails,
}

#[derive(Default, Deserialize)]
pub struct PromptTokensDetails {
    #[serde(default)]
    pub cached_tokens: u32,
}

#[derive(Default, Deserialize)]
pub struct CompletionTokensDetails {
    #[serde(default)]
    pub reasoning_tokens: u32,
}

/// 运行时 LLM 后端实例枚举
pub enum LlmProvider {
    OpenAIChat(openai_chat::OpenAIChatProvider),
    OpenAIResponses(openai_responses::OpenAIResponsesProvider),
}

impl LlmProvider {
    pub async fn complete(&self, request: &LlmRequest<'_>, model: &str) -> Result<String> {
        match self {
            LlmProvider::OpenAIChat(p) => p.complete(request, model).await,
            LlmProvider::OpenAIResponses(_) => todo!("未实现resonses接口的provider"),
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
            ProviderKind::OpenaiChat => {
                LlmProvider::OpenAIChat(openai_chat::OpenAIChatProvider::new(
                    &cfg.api_key,
                    &cfg.base_url,
                    cfg.timeout_seconds,
                ))
            }
            ProviderKind::OpenaiResponses => {
                //  LlmProvider::OpenAIResponses(
                //     openai_responses::OpenAIResponsesProvider::new(
                //         &cfg.api_key,
                //         &cfg.base_url,
                //         cfg.timeout_seconds,
                //     ),
                // )
                todo!("暂时不实现responses provider")
            }
        }
    }
}
