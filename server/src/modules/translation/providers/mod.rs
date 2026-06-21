pub mod openai_chat;
pub mod openai_responses;

use crate::config::ProviderKind;
use crate::modules::translation::llm_client::{LlmClientRequestConfig, LlmMessage};
use anyhow::Result;
use serde::Deserialize;

/// LLM 单次调用的完整返回结果
pub struct LlmCompletion {
    pub text: String,
    /// true 表示 finish_reason == "length"，响应被截断，内容可能不完整
    pub truncated: bool,
}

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

#[derive(thiserror::Error, Debug)]
pub enum LlmProviderError {
    #[error("模型返回被截断, 原始返回文本: {0}", )]
    Truncated(String),  // 返回被截断
    
    
}

/// 运行时 LLM 后端实例枚举
pub enum LlmProvider {
    OpenAIChat(openai_chat::OpenAIChatProvider),
    OpenAIResponses(openai_responses::OpenAIResponsesProvider),
}

impl LlmProvider {
    pub async fn complete(&self, messages: &Vec<LlmMessage>) -> Result<LlmCompletion> {
        match self {
            LlmProvider::OpenAIChat(p) => p.complete(messages).await,
            LlmProvider::OpenAIResponses(_) => todo!("未实现resonses接口的provider"),
        }
    }

    pub fn build(req_config: LlmClientRequestConfig) -> Self {
        match req_config.req_type {
            ProviderKind::OpenaiChat => {
                LlmProvider::OpenAIChat(openai_chat::OpenAIChatProvider::new(req_config))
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
