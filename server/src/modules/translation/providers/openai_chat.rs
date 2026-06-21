use anyhow::{Result, anyhow};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::warn;
use std::time::Duration;

use super::{LlmCompletion, Usage};
use crate::{
    modules::translation::llm_client::{LlmClientRequestConfig, LlmMessage},
    utils::json_helper::json_value_merge,
};

pub struct OpenAIChatProvider {
    client: Client,
    req_config: LlmClientRequestConfig,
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
    #[serde(default)]
    finish_reason: Option<String>, // "stop" | "length" | "content_filter" | null
}

impl OpenAIChatProvider {
    pub fn new(
        req_config: LlmClientRequestConfig 
    ) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(req_config.timeout_secs))
            .build()
            .expect("failed to create HTTP client");
        Self {
            client,
            req_config,
        }
    }

    pub async fn complete(
        &self,
        messages: &Vec<LlmMessage>,
    ) -> Result<LlmCompletion> {
        let url = format!("{}/chat/completions", self.req_config.base_url.trim_end_matches('/'));

        // let chat_req = ChatRequest {
        //     model: model.to_string(),
        //     messages,
        //     extra: request.extra_params.clone(),
        // };

        let req_body_str = {
            let mut chat_request_body = json!({
                "model": self.req_config.model_id,
                "messages": messages,
            });


            // 打印trace日志

            if let Some(extra_params) = &self.req_config.extra_param {
                json_value_merge(&mut chat_request_body, extra_params);
            }

            let json_text = serde_json::to_string(&chat_request_body)?;
            tracing::trace!(body = %serde_json::to_string_pretty(&chat_request_body).unwrap_or_else(|e| {
                warn!("chat request to string pretty fail: {}", e);
                json_text.to_string()
            }) , "LLM chat request body");

            json_text
        };

        tracing::debug!(
            model = self.req_config.model_id,
            url = %url,
            msg_count = messages.len(),
            "LLM chat request sending"
        );


        

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", &self.req_config.api_key))
            .header("Content-Type", "application/json")
            .body(req_body_str)
            .send()
            .await
            .map_err(|e| {
                tracing::error!(model = %self.req_config.model_id, url = %url, error = %e, "LLM chat request send failed");
                anyhow!("OpenAI request failed: {}", e)
            })?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            tracing::error!(model = %self.req_config.model_id, status = %status, body = %body, "LLM chat API error response");
            return Err(anyhow!("OpenAI API error {}: {}", status, body));
        }

        let resp_body = resp
            .text()
            .await
            .map_err(|e| anyhow!("failed to read OpenAI response: {}", e))?;

        let chat_resp: ChatResponse = serde_json::from_str(&resp_body).map_err(|e| {
            let preview = &resp_body[..resp_body.floor_char_boundary(resp_body.len().min(500))];
            tracing::error!(error = %e, body_preview = %preview, "LLM chat response parse failed");
            anyhow!("failed to parse OpenAI response: {} | body: {}", e, preview)
        })?;

        let choice = chat_resp.choices.first();
        let text = choice.map(|c| c.message.content.clone()).unwrap_or_default();
        let truncated = choice
            .and_then(|c| c.finish_reason.as_deref())
            .map(|r| r == "length")
            .unwrap_or(false);

        if truncated {
            tracing::warn!(
                model = %self.req_config.model_id,
                text_chars = text.chars().count(),
                "LLM response truncated (finish_reason=length)"
            );
        }

        tracing::debug!(
            model = %self.req_config.model_id,
            result_chars = text.chars().count(),
            truncated,
            prompt_tokens = chat_resp.usage.prompt_tokens,
            completion_tokens = chat_resp.usage.completion_tokens,
            total_tokens = chat_resp.usage.total_tokens,
            cached_tokens = chat_resp.usage.prompt_tokens_details.cached_tokens,
            reasoning_tokens = chat_resp.usage.completion_tokens_details.reasoning_tokens,
            "LLM chat response received"
        );
        tracing::trace!(text_preview = %&text[..text.floor_char_boundary(text.len())], "LLM chat response text");
        Ok(LlmCompletion { text, truncated })
    }
}
