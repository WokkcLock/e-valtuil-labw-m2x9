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

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .json(&ResponsesRequest {
                model: model.to_string(),
                input,
                instructions,
                extra: request.extra_params,
            })
            .send()
            .await
            .map_err(|e| anyhow!("OpenAI Responses request failed: {}", e))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("OpenAI Responses API error {}: {}", status, body));
        }

        let api_resp: ResponsesApiResponse = resp
            .json()
            .await
            .map_err(|e| anyhow!("failed to parse response: {}", e))?;

        let text = api_resp
            .output
            .iter()
            .find(|item| item.item_type == "message")
            .and_then(|item| item.content.as_ref())
            .and_then(|content| content.first())
            .and_then(|c| c.text.clone())
            .unwrap_or_default();

        Ok(text)
    }
}
