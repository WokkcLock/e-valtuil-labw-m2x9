use reqwest::Client;
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

use super::{ProviderExecConfig, ResponseFormatSpec, LlmProviderError, Usage};
use crate::modules::translation::llm_client::{LlmClientRequestConfig, LlmMessage};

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

// ---------------------------------------------------------------------------
// 零 clone 请求体序列化（教学版）
// ---------------------------------------------------------------------------

/// system message 序列化代理：`{"role":"system","content": content}`。
/// content 借用 &str 直接序列化，**不 clone**（对比 `LlmMessage::system(system)` 会 `to_string`）。
struct SysMsg<'a>(&'a str);

impl<'a> Serialize for SysMsg<'a> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(Some(2))?;
        m.serialize_entry("role", "system")?;
        m.serialize_entry("content", self.0)?;
        m.end()
    }
}

/// 借用 system &str + history，序列化为 `[{"role":"system","content": system}, ...history]`。
/// system 与 history 都借用序列化，**全程零 clone**。
struct MessagesRef<'a> {
    system: &'a str,
    history: &'a [LlmMessage],
}

impl<'a> Serialize for MessagesRef<'a> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(Some(self.history.len() + 1))?;
        seq.serialize_element(&SysMsg(self.system))?;
        for m in self.history {
            seq.serialize_element(m)?;
        }
        seq.end()
    }
}

/// 完整请求体：借用 model / messages / response_format / extra_params，一次性序列化为 JSON 字符串。
/// 不经过 `serde_json::Value` 中间结构，messages（system + history）零 clone。
struct ChatRequestBody<'a> {
    model: &'a str,
    messages: MessagesRef<'a>,
    response_format: Option<&'a serde_json::Value>,
    extra_params: &'a serde_json::Value,
}

impl<'a> Serialize for ChatRequestBody<'a> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(None)?;
        map.serialize_entry("model", self.model)?;
        map.serialize_entry("messages", &self.messages)?;
        if let Some(rf) = self.response_format {
            map.serialize_entry("response_format", rf)?;
        }
        // extra_params 字段级 merge（后于 response_format 写入，agent overlay 可覆盖）
        if let Some(obj) = self.extra_params.as_object() {
            for (k, v) in obj {
                map.serialize_entry(k, v)?;
            }
        }
        map.end()
    }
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

    /// 发送一次 chat 请求。**零 clone**：system &str + history 借用序列化（[ChatRequestBody]），
    /// 不构造中间 owned LlmMessage / serde_json::Value（messages 部分）。
    /// response_format 按 cfg 分级构造（schema clone 一次进 Value，序列化借用）；
    /// extra_params 从 cfg（已合并）字段级 merge。
    pub async fn execute(
        &self,
        system: &str,
        history: &Vec<LlmMessage>,
        cfg: &ProviderExecConfig<'_>,
    ) -> Result<String, LlmProviderError> {
        let url = format!("{}/chat/completions", self.req_config.base_url.trim_end_matches('/'));

        let req_body_str = {
            // response_format 预构造为 Value（schema clone 一次；序列化时借用，不重复 clone）
            let response_format_value: Option<serde_json::Value> = match &cfg.response_format {
                ResponseFormatSpec::None => None,
                ResponseFormatSpec::JsonObject => Some(json!({ "type": "json_object" })),
                ResponseFormatSpec::JsonSchema { schema } => {
                    // name 取自 schema 的 title（schemars 生成的 schema 含 title，如 "BootstrapState"）
                    let name = schema.get("title").and_then(|t| t.as_str()).unwrap_or("output");
                    Some(json!({
                        "type": "json_schema",
                        "json_schema": { "name": name, "strict": true, "schema": schema }
                    }))
                }
            };

            // 零 clone 请求体：messages 借用 system+history，response_format/extra 借用 Value
            let body = ChatRequestBody {
                model: &self.req_config.model_id,
                messages: MessagesRef { system, history: history.as_slice() },
                response_format: response_format_value.as_ref(),
                extra_params: cfg.extra_params,
            };

            // 序列化失败靠 #[from] 自动转 RequestSerialize
            let json_text = serde_json::to_string(&body)?;
            tracing::trace!(
                body = %serde_json::to_string_pretty(&body).unwrap_or_else(|e| {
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
