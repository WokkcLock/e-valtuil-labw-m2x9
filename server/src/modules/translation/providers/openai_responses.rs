use anyhow::{anyhow, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use super::Usage;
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
    #[serde(default)]
    usage: Usage,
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

// impl OpenAIResponsesProvider {
//     pub async fn complete(&self, request: LlmRequest, model: &str) -> Result<String> {
//         let mut instructions_parts = Vec::new();
//         let mut input_parts = Vec::new();
//
//         for msg in &request.messages {
//             match msg.role {
//                 crate::modules::translation::llm_client::MessageRole::System => {
//                     instructions_parts.push(msg.content.clone());
//                 }
//                 _ => {
//                     input_parts.push(msg.content.clone());
//                 }
//             }
//         }
//
//         let instructions = instructions_parts.join("\n\n");
//         let input = input_parts.join("\n\n");
//
//         let url = format!("{}/responses", self.base_url.trim_end_matches('/'));
//
//         let req = ResponsesRequest {
//             model: model.to_string(),
//             input,
//             instructions,
//             extra: request.extra_params,
//         };
//
//         let req_body = serde_json::to_string(&req).unwrap_or_default();
//         tracing::debug!(
//             model = %model,
//             url = %url,
//             body_len = req_body.len(),
//             "LLM responses request sending"
//         );
//         tracing::trace!(body = %req_body, "LLM responses request body");
//
//         let resp = self
//             .client
//             .post(&url)
//             .header("Authorization", format!("Bearer {}", self.api_key))
//             .header("Content-Type", "application/json")
//             .body(req_body)
//             .send()
//             .await
//             .map_err(|e| {
//                 tracing::error!(model = %model, url = %url, error = %e, "LLM responses request send failed");
//                 anyhow!("OpenAI Responses request failed: {}", e)
//             })?;
//
//         let status = resp.status();
//         if !status.is_success() {
//             let body = resp.text().await.unwrap_or_default();
//             tracing::error!(model = %model, status = %status, body = %body, "LLM responses API error response");
//             return Err(anyhow!("OpenAI Responses API error {}: {}", status, body));
//         }
//
//         let resp_body = resp.text().await
//             .map_err(|e| anyhow!("failed to read response body: {}", e))?;
//
//         let api_resp: ResponsesApiResponse = serde_json::from_str(&resp_body)
//             .map_err(|e| {
//                 let preview = &resp_body[..resp_body.floor_char_boundary(resp_body.len().min(500))];
//                 tracing::error!(error = %e, body_preview = %preview, "LLM responses parse failed");
//                 anyhow!("failed to parse response: {} | body: {}", e, preview)
//             })?;
//
//         let text = api_resp
//             .output
//             .iter()
//             .find(|item| item.item_type == "message")
//             .and_then(|item| item.content.as_ref())
//             .and_then(|content| content.first())
//             .and_then(|c| c.text.clone())
//             .unwrap_or_default();
//
//         tracing::debug!(
//             model = %model,
//             result_chars = text.chars().count(),
//             prompt_tokens = api_resp.usage.prompt_tokens,
//             completion_tokens = api_resp.usage.completion_tokens,
//             total_tokens = api_resp.usage.total_tokens,
//             cached_tokens = api_resp.usage.prompt_tokens_details.cached_tokens,
//             reasoning_tokens = api_resp.usage.completion_tokens_details.reasoning_tokens,
//             "LLM responses response received"
//         );
//         tracing::trace!(text_preview = %&text[..text.floor_char_boundary(text.len())], "LLM responses response text");
//         Ok(text)
//     }
// }
