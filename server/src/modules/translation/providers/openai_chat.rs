use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::error::AppError;
use super::{ProviderRequest, ProviderResponse, TranslateProvider};

#[derive(Debug, Clone)]
pub struct OpenAIChatProvider {
    client: Client,
    api_key: String,
    base_url: String,
}

impl OpenAIChatProvider {
    pub fn new(api_key: &str, base_url: &str, timeout_secs: u64) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .expect("failed to create HTTP client");
        Self {
            client,
            api_key: api_key.to_string(),
            base_url: base_url.to_string(),
        }
    }
}

#[derive(Serialize)]
struct ChatRequest {
    model: String,
    messages: Vec<ChatMessage>,
    temperature: f32,
    #[serde(flatten)]
    extra: serde_json::Value,
}

#[derive(Serialize, Deserialize)]
struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessage,
}

#[async_trait]
impl TranslateProvider for OpenAIChatProvider {
    async fn translate(&self, request: ProviderRequest) -> crate::error::AppResult<ProviderResponse> {
        let mut messages = vec![
            ChatMessage {
                role: "system".into(),
                content: request.system_prompt,
            },
        ];

        if !request.glossary_text.is_empty() {
            messages.push(ChatMessage {
                role: "system".into(),
                content: format!("Glossary:\n{}", request.glossary_text),
            });
        }

        if !request.context_before.is_empty() {
            messages.push(ChatMessage {
                role: "assistant".into(),
                content: format!("Previous context:\n{}", request.context_before),
            });
        }

        messages.push(ChatMessage {
            role: "user".into(),
            content: format!(
                "Translate the following text (direction: {}):\n\n{}",
                request.direction, request.source_text
            ),
        });

        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .json(&ChatRequest {
                model: request.model,
                messages,
                temperature: 0.3,
                extra: request.extra_params,
            })
            .send()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("OpenAI request failed: {}", e)))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            tracing::error!(status = %status, body = %body, "OpenAI API error response");
            return Err(AppError::Internal(anyhow::anyhow!("OpenAI API error {}: {}", status, body)));
        }

        let chat_resp: ChatResponse = resp
            .json()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to parse OpenAI response: {}", e)))?;

        let translated_text = chat_resp
            .choices
            .first()
            .map(|c| c.message.content.clone())
            .unwrap_or_default();

        Ok(ProviderResponse { translated_text })
    }

    fn name(&self) -> &str {
        "openai_chat"
    }
}
