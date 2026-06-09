use anyhow::{anyhow, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::modules::translation::llm_client::LlmRequest;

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

impl OpenAIResponsesProvider {
    pub async fn complete(&self, request: LlmRequest, model: &str) -> Result<String> {
        let mut instructions_parts = Vec::new();
        let mut input_parts = Vec::new();

        for msg in &request.messages {
            match msg.role {
                crate::modules::translation::llm_client::MessageRole::System => {
                    instructions_parts.push(msg.content.clone());
                }
                _ => {
                    input_parts.push(msg.content.clone());
                }
            }
        }

        let instructions = instructions_parts.join("\n\n");
        let input = input_parts.join("\n\n");

        let url = format!("{}/responses", self.base_url.trim_end_matches('/'));

        let req = ResponsesRequest {
            model: model.to_string(),
            input: input.clone(),
            instructions: instructions.clone(),
            extra: request.extra_params,
        };

        tracing::debug!(
            model = %model,
            url = %url,
            input_len = input.len(),
            instructions_len = instructions.len(),
            "LLM responses request sending"
        );
        tracing::trace!(input = %input, instructions = %instructions, "LLM responses request content");

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .json(&req)
            .send()
            .await
            .map_err(|e| {
                tracing::error!(model = %model, url = %url, error = %e, "LLM responses request send failed");
                anyhow!("OpenAI Responses request failed: {}", e)
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            tracing::error!(model = %model, status = %status, body = %body, "LLM responses API error response");
            return Err(anyhow!("OpenAI Responses API error {}: {}", status, body));
        }

        let resp_body = resp.text().await
            .map_err(|e| anyhow!("failed to read response body: {}", e))?;

        let api_resp: ResponsesApiResponse = serde_json::from_str(&resp_body)
            .map_err(|e| {
                let preview = &resp_body[..resp_body.floor_char_boundary(resp_body.len().min(500))];
                tracing::error!(error = %e, body_preview = %preview, "LLM responses parse failed");
                anyhow!("failed to parse response: {} | body: {}", e, preview)
            })?;

        let text = api_resp
            .output
            .iter()
            .find(|item| item.item_type == "message")
            .and_then(|item| item.content.as_ref())
            .and_then(|content| content.first())
            .and_then(|c| c.text.clone())
            .unwrap_or_default();

        tracing::debug!(
            model = %model,
            result_chars = text.chars().count(),
            output_items = api_resp.output.len(),
            "LLM responses response received"
        );
        tracing::trace!(text_preview = %&text[..text.floor_char_boundary(text.len().min(205))], "LLM responses response text");
        Ok(text)
    }
}
