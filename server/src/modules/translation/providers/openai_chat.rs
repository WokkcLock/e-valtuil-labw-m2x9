use anyhow::{anyhow, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

use super::Usage;
use crate::{modules::translation::llm_client::{LlmMessage, LlmRequest}, utils::json_helper::json_value_merge};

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
    #[serde(default)]
    usage: Usage,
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
    pub async fn complete(&self, request: &LlmRequest<'_>, model: &str) -> Result<String> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));

        let messages: Vec<ChatMessage> = request
            .messages
            .iter()
            .map(|m| ChatMessage {
                role: role_name(m).to_string(),
                content: m.content.clone(),
            })
            .collect();

        // let chat_req = ChatRequest {
        //     model: model.to_string(),
        //     messages,
        //     extra: request.extra_params.clone(),
        // };
        let chat_request_body = json!({
            "model": model.to_string(),
            "messages": messages,
        });

        json_value_merge(&mut chat_request_body, &request.extra_params);


        let req_body = serde_json::to_string(&chat_req).unwrap_or_default();
        tracing::debug!(
            model = %model,
            url = %url,
            body_len = req_body.len(),
            msg_count = chat_req.messages.len(),
            "LLM chat request sending"
        );
        tracing::trace!(body = %req_body, "LLM chat request body");

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .body(req_body)
            .send()
            .await
            .map_err(|e| {
                tracing::error!(model = %model, url = %url, error = %e, "LLM chat request send failed");
                anyhow!("OpenAI request failed: {}", e)
            })?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            tracing::error!(model = %model, status = %status, body = %body, "LLM chat API error response");
            return Err(anyhow!("OpenAI API error {}: {}", status, body));
        }

        let resp_body = resp.text().await
            .map_err(|e| anyhow!("failed to read OpenAI response: {}", e))?;

        let chat_resp: ChatResponse = serde_json::from_str(&resp_body)
            .map_err(|e| {
                let preview = &resp_body[..resp_body.floor_char_boundary(resp_body.len().min(500))];
                tracing::error!(error = %e, body_preview = %preview, "LLM chat response parse failed");
                anyhow!("failed to parse OpenAI response: {} | body: {}", e, preview)
            })?;

        let text = chat_resp
            .choices
            .first()
            .map(|c| c.message.content.clone())
            .unwrap_or_default();

        tracing::debug!(
            model = %model,
            result_chars = text.chars().count(),
            prompt_tokens = chat_resp.usage.prompt_tokens,
            completion_tokens = chat_resp.usage.completion_tokens,
            total_tokens = chat_resp.usage.total_tokens,
            cached_tokens = chat_resp.usage.prompt_tokens_details.cached_tokens,
            reasoning_tokens = chat_resp.usage.completion_tokens_details.reasoning_tokens,
            "LLM chat response received"
        );
        tracing::trace!(text_preview = %&text[..text.floor_char_boundary(text.len())], "LLM chat response text");
        Ok(text)
    }
}
