use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use super::{ProviderRequest, ProviderResponse, TranslateProvider};
use crate::error::AppError;

#[derive(Debug, Clone)]
pub struct OpenAIResponsesProvider {
    client: Client,
    api_key: String,
    base_url: String,
}

impl OpenAIResponsesProvider {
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
struct ResponsesRequest {
    model: String,
    input: String,
    instructions: String,
    temperature: f32,
    #[serde(flatten)]
    extra: serde_json::Value,
}

#[derive(Deserialize)]
struct ResponsesApiResponse {
    output: Vec<OutputItem>,
}

#[derive(Deserialize)]
struct OutputItem {
    #[serde(rename = "type")]
    item_type: String,
    content: Option<Vec<ContentItem>>,
}

#[derive(Deserialize)]
struct ContentItem {
    text: Option<String>,
}

#[async_trait]
impl TranslateProvider for OpenAIResponsesProvider {
    async fn translate(
        &self,
        request: ProviderRequest,
    ) -> crate::error::AppResult<ProviderResponse> {
        let instructions = format!(
            "{}\n\n{}\n\nDirection: {}",
            request.system_prompt,
            if request.glossary_text.is_empty() {
                String::new()
            } else {
                format!("Glossary:\n{}", request.glossary_text)
            },
            request.direction,
        );

        let input = if request.context_before.is_empty() {
            request.source_text
        } else {
            format!(
                "Previous context:\n{}\n\nTranslate:\n{}",
                request.context_before, request.source_text
            )
        };

        let url = format!("{}/responses", self.base_url.trim_end_matches('/'));

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .json(&ResponsesRequest {
                model: request.model,
                input,
                instructions,
                temperature: request.temperature,
                extra: request.extra_params,
            })
            .send()
            .await
            .map_err(|e| {
                AppError::Internal(anyhow::anyhow!("OpenAI Responses request failed: {}", e))
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(AppError::Internal(anyhow::anyhow!(
                "OpenAI Responses API error {}: {}",
                status,
                body
            )));
        }

        let api_resp: ResponsesApiResponse = resp
            .json()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to parse response: {}", e)))?;

        let translated_text = api_resp
            .output
            .iter()
            .find(|item| item.item_type == "message")
            .and_then(|item| item.content.as_ref())
            .and_then(|content| content.first())
            .and_then(|c| c.text.clone())
            .unwrap_or_default();

        Ok(ProviderResponse { translated_text })
    }

    fn name(&self) -> &str {
        "openai_responses"
    }
}
