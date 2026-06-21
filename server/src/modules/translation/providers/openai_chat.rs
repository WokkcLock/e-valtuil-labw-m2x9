use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

use super::{ProviderExecConfig, ResponseFormatSpec, LlmProviderError, Usage};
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

    /// 发送一次 chat 请求。system 现造（clone 字符串，廉价），与 history 引用拼接，**不 clone history**。
    /// response_format 按 cfg 分级构造；extra_params 从 cfg（已合并）merge。
    pub async fn execute(
        &self,
        system: &str,
        history: &Vec<LlmMessage>,
        cfg: &ProviderExecConfig<'_>,
    ) -> Result<String, LlmProviderError> {
        let url = format!("{}/chat/completions", self.req_config.base_url.trim_end_matches('/'));

        let req_body_str = {
            // system 每次现造（仅 clone system 字符串）
            let system_msg = LlmMessage::system(system);
            // 引用拼接 [system, ...history]，不 clone history 内容
            let msgs: Vec<&LlmMessage> = std::iter::once(&system_msg)
                .chain(history.iter())
                .collect();

            let mut chat_request_body = json!({
                "model": self.req_config.model_id,
                "messages": msgs,
            });

            // response_format 按 cfg 分级构造
            match &cfg.response_format {
                ResponseFormatSpec::None => {}
                ResponseFormatSpec::JsonObject => {
                    chat_request_body["response_format"] = json!({ "type": "json_object" });
                }
                ResponseFormatSpec::JsonSchema { schema } => {
                    // name 取自 schema 的 title（schemars 生成的 schema 含 title，如 "BootstrapState"）
                    let name = schema.get("title").and_then(|t| t.as_str()).unwrap_or("output");
                    chat_request_body["response_format"] = json!({
                        "type": "json_schema",
                        "json_schema": { "name": name, "strict": true, "schema": schema }
                    });
                }
            }

            // extra_params（已由 client 合并 config ⊕ agent）merge 进请求体
            json_value_merge(&mut chat_request_body, cfg.extra_params);

            // 序列化失败靠 #[from] 自动转 RequestSerialize
            let json_text = serde_json::to_string(&chat_request_body)?;
            tracing::trace!(
                body = %serde_json::to_string_pretty(&chat_request_body).unwrap_or_else(|e| {
                    tracing::warn!("chat request to_string_pretty fail: {}", e);
                    json_text.clone()
                }),
                "LLM chat request body"
            );
            json_text
        };

        tracing::debug!(
            model = self.req_config.model_id,
            url = %url,
            msg_count = history.len() + 1, // +1 for system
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
                LlmProviderError::Network(e)
            })?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            tracing::error!(model = %self.req_config.model_id, status = %status, body = %body, "LLM chat API error response");
            return Err(LlmProviderError::HttpStatus { status: status.as_u16(), body });
        }

        // 读响应体失败靠 #[from] 自动转 Network
        let resp_body = resp.text().await?;

        let chat_resp: ChatResponse = serde_json::from_str(&resp_body).map_err(|e| {
            let preview = &resp_body[..resp_body.floor_char_boundary(resp_body.len().min(500))];
            tracing::error!(error = %e, body_preview = %preview, "LLM chat response parse failed");
            LlmProviderError::ResponseParse { source: e, body: preview.to_string() }
        })?;

        let choice = chat_resp.choices.first();
        let text = choice.map(|c| c.message.content.clone()).unwrap_or_default();
        let finish = choice.and_then(|c| c.finish_reason.as_deref());

        tracing::debug!(
            model = self.req_config.model_id,
            result_chars = text.chars().count(),
            finish_reason = finish.unwrap_or("none"),
            prompt_tokens = chat_resp.usage.prompt_tokens,
            completion_tokens = chat_resp.usage.completion_tokens,
            total_tokens = chat_resp.usage.total_tokens,
            cached_tokens = chat_resp.usage.prompt_tokens_details.cached_tokens,
            reasoning_tokens = chat_resp.usage.completion_tokens_details.reasoning_tokens,
            "LLM chat response received"
        );
        tracing::trace!(text_preview = %&text[..text.floor_char_boundary(text.len())], "LLM chat response text");

        match finish {
            None | Some("stop") => Ok(text),
            Some("length") => Err(LlmProviderError::AbnormalFinish(
                super::AbnormalFinishReason::Length(text),
            )),
            Some(other) => {
                tracing::warn!(finish_reason = other, "unhandled abnormal finish_reason, returning text as-is");
                Ok(text)
            }
        }
    }
}
