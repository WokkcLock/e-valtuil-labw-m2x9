use anyhow::{anyhow, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::modules::translation::llm_client::{LlmMessage, LlmRequest};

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

fn role_name(msg: &LlmMessage) -> &'static str {
    use crate::modules::translation::llm_client::MessageRole;
    match msg.role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
    }
}

impl OpenAIChatProvider {
    pub async fn complete(&self, request: LlmRequest, model: &str) -> Result<String> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));

        let messages: Vec<ChatMessage> = request
            .messages
            .iter()
            .map(|m| ChatMessage {
                role: role_name(m).to_string(),
                content: m.content.clone(),
            })
            .collect();

        let chat_req = ChatRequest {
            model: model.to_string(),
            messages,
            extra: request.extra_params,
        };

        let req_body = serde_json::to_string(&chat_req).unwrap_or_default();
        tracing::debug!(model = %model, url = %url, body_len = req_body.len(), "LLM request");

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .body(req_body)
            .send()
            .await
            .map_err(|e| anyhow!("OpenAI request failed: {}", e))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("OpenAI API error {}: {}", status, body));
        }

        let resp_body = resp.text().await
            .map_err(|e| anyhow!("failed to read OpenAI response: {}", e))?;

        let chat_resp: ChatResponse = serde_json::from_str(&resp_body)
            .map_err(|e| anyhow!("failed to parse OpenAI response: {} | body: {}",
                e,
                &resp_body[..resp_body.floor_char_boundary(resp_body.len().min(500))]
            ))?;

        let text = chat_resp
            .choices
            .first()
            .map(|c| c.message.content.clone())
            .unwrap_or_default();

        tracing::debug!(result_chars = text.chars().count(), "LLM response");
        Ok(text)
    }
}
