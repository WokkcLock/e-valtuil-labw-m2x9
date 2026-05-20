pub mod openai_chat;
pub mod openai_responses;

use async_trait::async_trait;
use super::models::{ProviderRequest, ProviderResponse};

#[async_trait]
pub trait TranslateProvider: Send + Sync {
    async fn translate(&self, request: ProviderRequest) -> crate::error::AppResult<ProviderResponse>;
    fn name(&self) -> &str;
}
