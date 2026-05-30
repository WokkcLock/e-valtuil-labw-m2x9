use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use super::{ProviderRequest, ProviderResponse, TranslateProvider};
use crate::error::AppError;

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
    async fn translate(
        &self,
        request: ProviderRequest,
    ) -> crate::error::AppResult<ProviderResponse> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));

        tracing::debug!(
            url = %url,
            model = %request.model,
            direction = %request.direction,
            source_chars = request.source_text.chars().count(),
            extra_params = %request.extra_params,
            system_prompt_len = request.system_prompt.len(),
            glossary_len = request.glossary_text.len(),
            context_len = request.context_before.len(),
            "LLM translate request",
        );

        let mut messages = vec![ChatMessage {
            role: "system".into(),
            content: request.system_prompt,
        }];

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

        let chat_req = ChatRequest {
            model: request.model,
            messages,
            temperature: request.temperature,
            extra: request.extra_params,
        };

        let req_body = serde_json::to_string(&chat_req).unwrap_or_default();
        tracing::debug!(body = %req_body, "LLM request body");
        let auth_header = format!("Bearer {}", self.api_key);
        let auth_header_masked =
            format!("Bearer {}...", &self.api_key[..self.api_key.len().min(8)]);
        tracing::debug!(
            authorization = %auth_header_masked,
            content_type = "application/json",
            "LLM request headers",
        );

        let resp = self
            .client
            .post(&url)
            .header("Authorization", auth_header)
            .header("Content-Type", "application/json")
            .body(req_body)
            .send()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("OpenAI request failed: {}", e)))?;

        let status = resp.status();
        tracing::debug!(status = %status, url = %url, "LLM response status");

        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            tracing::error!(status = %status, body = %body, "OpenAI API error response");
            return Err(AppError::Internal(anyhow::anyhow!(
                "OpenAI API error {}: {}",
                status,
                body
            )));
        }

        let resp_body = resp.text().await.map_err(|e| {
            AppError::Internal(anyhow::anyhow!("failed to read OpenAI response: {}", e))
        })?;
        tracing::debug!(body = %resp_body, "LLM response body");

        let chat_resp: ChatResponse = serde_json::from_str(&resp_body).map_err(|e| {
            AppError::Internal(anyhow::anyhow!(
                "failed to parse OpenAI response: {} | body: {}",
                e,
                &resp_body[..resp_body.floor_char_boundary(resp_body.len().min(500))]
            ))
        })?;

        let translated_text = chat_resp
            .choices
            .first()
            .map(|c| c.message.content.clone())
            .unwrap_or_default();

        tracing::debug!(
            result_chars = translated_text.chars().count(),
            "LLM translate response",
        );

        Ok(ProviderResponse { translated_text })
    }

    fn name(&self) -> &str {
        "openai_chat"
    }
}
