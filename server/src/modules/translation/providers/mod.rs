pub mod openai_chat;
pub mod openai_responses;

use super::models::{ProviderRequest, ProviderResponse};
use crate::config::{LlmProviderConfig, ProviderKind};
use async_trait::async_trait;

#[async_trait]
pub trait TranslateProvider: Send + Sync {
    async fn translate(
        &self,
        request: ProviderRequest,
    ) -> crate::error::AppResult<ProviderResponse>;
    fn name(&self) -> &str;
}

pub fn build_provider(cfg: &LlmProviderConfig) -> Box<dyn TranslateProvider> {
    match cfg.kind {
        ProviderKind::OpenaiChat => Box::new(openai_chat::OpenAIChatProvider::new(
            &cfg.api_key,
            &cfg.base_url,
            cfg.timeout_seconds,
        )),
        ProviderKind::OpenaiResponses => Box::new(openai_responses::OpenAIResponsesProvider::new(
            &cfg.api_key,
            &cfg.base_url,
            cfg.timeout_seconds,
        )),
    }
}
