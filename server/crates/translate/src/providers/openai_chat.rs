use reqwest::Client;
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::time::Duration;
use uuid::Uuid;

use super::{AbnormalFinishReason, ProviderExecConfig, ResponseFormatSpec, LlmProviderError, Usage};
use crate::llm_client::{LlmClientRequestConfig, LlmMessage};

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
// 流式（SSE）响应解析
// ---------------------------------------------------------------------------

/// 单个 SSE chunk：`data: { ... }`。choices 可能为空（仅含 usage 的尾部 chunk）。
#[derive(Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    /// 仅在 stream_options.include_usage=true 时，最后一个 chunk 携带
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: StreamDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    /// 思考模型（GLM-5.x / DeepSeek-R / Doubao Thinking 等）的思维链增量，仅用于观测计数，不拼入正文
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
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
    stream: bool,
}

impl<'a> Serialize for ChatRequestBody<'a> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let extra_obj = self.extra_params.as_object();
        let has_extra_stream_options = extra_obj.is_some_and(|o| o.contains_key("stream_options"));

        let mut map = s.serialize_map(None)?;
        map.serialize_entry("model", self.model)?;
        map.serialize_entry("messages", &self.messages)?;
        if self.stream {
            // 在自定义请求中添加流式
            map.serialize_entry("stream", &true)?;
            // 请求在末尾 chunk 回传 usage，便于 token 统计与限流；
            // 若 extra_params 显式覆盖了 stream_options，则以 extra_params 为准且不重复写入
            if !has_extra_stream_options {
                map.serialize_entry("stream_options", &json!({ "include_usage": true }))?;
            }
        }
        if let Some(rf) = self.response_format {
            map.serialize_entry("response_format", rf)?;
        }
        // extra_params 字段级 merge：跳过顶层受控字段，避免序列化出重复 JSON 键
        if let Some(obj) = extra_obj {
            for (k, v) in obj {
                if matches!(k.as_str(), "model" | "messages" | "stream" | "response_format") {
                    continue;
                }
                if k == "stream_options" && v.is_null() {
                    continue;
                }
                map.serialize_entry(k, v)?;
            }
        }
        map.end()
    }
}

/// 展开配置模板中的内置占位符：`{{session_id}}`、`{{request_id}}`、`{{model}}`、`{{api_key}}`。
fn render_header_template(
    template: &str,
    session_id: &str,
    request_id: &str,
    model: &str,
    api_key: &str,
) -> String {
    if !template.contains("{{") {
        return template.to_string();
    }
    template
        .replace("{{session_id}}", session_id)
        .replace("{{request_id}}", request_id)
        .replace("{{model}}", model)
        .replace("{{api_key}}", api_key)
}

/// 根据 `base_url` 与可选 `chat_path`（默认 `"/chat/completions"`，支持 `{{model}}`）拼装完整接口 URL。
fn build_endpoint_url(base_url: &str, chat_path: &str, model: &str) -> String {
    let rendered_path = if chat_path.contains("{{model}}") {
        chat_path.replace("{{model}}", model)
    } else {
        chat_path.to_string()
    };
    let trimmed_path = rendered_path.trim();
    if trimmed_path.starts_with("http://") || trimmed_path.starts_with("https://") {
        return trimmed_path.to_string();
    }
    let base = base_url.trim_end_matches('/');
    if trimmed_path.is_empty() {
        return base.to_string();
    }
    if trimmed_path.starts_with('?') {
        return format!("{base}{trimmed_path}");
    }
    format!("{base}/{}", trimmed_path.trim_start_matches('/'))
}

/// 构造单次请求的全部 HTTP 请求头（自定义模板展开 + 默认 `Authorization`/`Content-Type` 兜底）。
///
/// 规则：
/// - 配置的头支持 `{{session_id}}` / `{{request_id}}` / `{{model}}` / `{{api_key}}`；
/// - 展开后为空字符串 `""` 时省略该头（可用于显式关闭默认 `Authorization`，或模型级取消继承）；
/// - 未显式配置 `Authorization`（大小写不敏感）且 `api_key` 非空时，自动补 `Authorization: Bearer <api_key>`；
/// - 未显式配置 `Content-Type`（大小写不敏感）时，自动补 `Content-Type: application/json`。
fn build_request_headers(
    configured: &HashMap<String, String>,
    session_id: &str,
    request_id: &str,
    model: &str,
    api_key: &str,
) -> Vec<(String, String)> {
    let mut keys: Vec<&String> = configured.keys().collect();
    keys.sort();

    let mut out = Vec::with_capacity(keys.len() + 2);
    let mut has_authorization = false;
    let mut has_content_type = false;

    for key in keys {
        if key.eq_ignore_ascii_case("authorization") {
            has_authorization = true;
        }
        if key.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        let rendered = render_header_template(&configured[key], session_id, request_id, model, api_key);
        if !rendered.is_empty() {
            out.push((key.clone(), rendered));
        }
    }

    if !has_authorization && !api_key.is_empty() {
        out.push(("Authorization".to_string(), format!("Bearer {api_key}")));
    }
    if !has_content_type {
        out.push(("Content-Type".to_string(), "application/json".to_string()));
    }
    out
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
        let url = build_endpoint_url(
            &self.req_config.base_url,
            &self.req_config.chat_path,
            &self.req_config.model_id,
        );
        let request_id = Uuid::now_v7().to_string();
        let headers = build_request_headers(
            &self.req_config.headers,
            &self.req_config.session_id,
            &request_id,
            &self.req_config.model_id,
            &self.req_config.api_key,
        );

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
                stream: self.req_config.stream,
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

        let mut req_builder = self.client.post(&url);
        for (name, value) in &headers {
            req_builder = req_builder.header(name, value);
        }

        let resp = req_builder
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

        // 成功响应：按 stream 配置分流。两条路径都产出 (text, finish_reason, usage)，
        // 后续日志与 finish 判定统一处理。
        let (text, finish, usage) = if self.req_config.stream {
            self.consume_stream(resp).await?
        } else {
            self.consume_full(resp).await?
        };

        tracing::debug!(
            model = self.req_config.model_id,
            result_chars = text.chars().count(),
            finish_reason = finish.as_deref().unwrap_or("none"),
            prompt_tokens = usage.prompt_tokens,
            completion_tokens = usage.completion_tokens,
            total_tokens = usage.total_tokens,
            cached_tokens = usage.prompt_tokens_details.cached_tokens,
            reasoning_tokens = usage.completion_tokens_details.reasoning_tokens,
            "LLM chat response received"
        );
        tracing::trace!(text_preview = %&text[..text.floor_char_boundary(text.len())], "LLM chat response text");

        match finish.as_deref() {
            None | Some("stop") => Ok(text),
            Some("length") => Err(LlmProviderError::AbnormalFinish(
                AbnormalFinishReason::Length(text),
            )),
            Some(other) => {
                tracing::warn!(finish_reason = other, "unhandled abnormal finish_reason, returning text as-is");
                Ok(text)
            }
        }
    }

    /// 非流式：一次性读 body 并解析为完整 `ChatResponse`。
    async fn consume_full(
        &self,
        resp: reqwest::Response,
    ) -> Result<(String, Option<String>, Usage), LlmProviderError> {
        // 读响应体失败靠 #[from] 自动转 Network
        let resp_body = resp.text().await?;

        let chat_resp: ChatResponse = serde_json::from_str(&resp_body).map_err(|e| {
            let preview = &resp_body[..resp_body.floor_char_boundary(resp_body.len().min(500))];
            tracing::error!(error = %e, body_preview = %preview, "LLM response parse failed");
            LlmProviderError::ResponseParse { source: e, body: preview.to_string() }
        })?;

        let choice = chat_resp.choices.first();
        let text = choice.map(|c| c.message.content.clone()).unwrap_or_default();
        let finish = choice.and_then(|c| c.finish_reason.clone());
        Ok((text, finish, chat_resp.usage))
    }

    /// 流式（SSE）：逐 chunk 累积 `delta.content`，捕获末尾 `finish_reason` 与 `usage`。
    ///
    /// 流式下首字节几秒即到，后续 chunk 持续流回，可规避中转代理（如 windhub.cc）
    /// 对整请求的 524 超时。`[DONE]` 为正常终止哨兵；若流提前结束则返回已累积文本。
    async fn consume_stream(
        &self,
        resp: reqwest::Response,
    ) -> Result<(String, Option<String>, Usage), LlmProviderError> {
        use futures::StreamExt;
        use std::time::Instant;

        let start = Instant::now();
        let mut stream = resp.bytes_stream();
        let mut text = String::new();
        let mut finish: Option<String> = None;
        let mut usage = Usage::default();
        let mut line_buf: Vec<u8> = Vec::new();

        // 流式可观测性：用首 token 延迟 / chunk 计数 / 总耗时体现"首字节早到、持续流回"的特征，
        // 这是流式规避中转代理 524 超时的核心证据。
        let mut raw_chunk_count = 0u64;        // 收到的 HTTP chunk 数
        let mut content_chunk_count = 0u64;    // 含非空 delta.content 的 SSE 事件数
        let mut reasoning_chars = 0usize;      // 思考模型 reasoning_content / reasoning 累积字符数（仅观测）
        let mut first_token_ms: Option<u64> = None; // 首个有内容的 chunk 距发送的耗时（TTFB）

        tracing::debug!(model = %self.req_config.model_id, "LLM chat response streaming started");

        let mut done_received = false;
        while let Some(chunk_res) = stream.next().await {
            // chunk 读取失败（连接中断等）→ Network，上层可重试
            let chunk = chunk_res.map_err(|e| {
                tracing::error!(model = %self.req_config.model_id, error = %e, elapsed_ms = start.elapsed().as_millis() as u64, "LLM stream chunk receive failed");
                LlmProviderError::Network(e)
            })?;
            raw_chunk_count += 1;
            // SSE 按行解析：用字节缓冲按完整行解码（extract_sse_lines），
            // 避免 TCP 分包切在多字节 UTF-8 字符中间时残缺字节被丢成 U+FFFD。
            for line in extract_sse_lines(&mut line_buf, &chunk) {
                // 仅认 `data: ` 前缀的事件行，其余（注释/空行/event: 等）忽略
                let payload = match line.strip_prefix("data:").map(str::trim) {
                    Some(p) => p,
                    None => continue,
                };
                if payload.is_empty() {
                    continue;
                }
                if payload == "[DONE]" {
                    done_received = true;
                    break;
                }

                match serde_json::from_str::<StreamChunk>(payload) {
                    Ok(c) => {
                        if let Some(choice) = c.choices.first() {
                            if let Some(content) = choice.delta.content.as_deref() {
                                if !content.is_empty() {
                                    content_chunk_count += 1;
                                    if first_token_ms.is_none() {
                                        first_token_ms = Some(start.elapsed().as_millis() as u64);
                                    }
                                }
                                text.push_str(content);
                            }
                            if let Some(rc) = choice.delta.reasoning_content.as_deref() {
                                reasoning_chars += rc.chars().count();
                            }
                            if let Some(r) = choice.delta.reasoning.as_deref() {
                                reasoning_chars += r.chars().count();
                            }
                            if let Some(fr) = choice.finish_reason.as_deref() {
                                finish = Some(fr.to_string());
                            }
                        }
                        if let Some(u) = c.usage {
                            usage = u;
                        }
                    }
                    Err(e) => {
                        // 单 chunk 解析失败不致命（跳过），避免整条响应作废
                        let preview = &payload[..payload.floor_char_boundary(payload.len().min(200))];
                        tracing::warn!(error = %e, chunk_preview = %preview, "LLM stream chunk parse failed, skipped");
                    }
                }
            }
            if done_received {
                break;
            }
        }

        // 统一收尾：两条结束路径（[DONE] 哨兵 / 流自然结束）都打一条流式统计
        let duration_ms = start.elapsed().as_millis() as u64;
        tracing::debug!(
            model = %self.req_config.model_id,
            first_token_ms = first_token_ms.unwrap_or(0),
            duration_ms = duration_ms,
            raw_chunk_count = raw_chunk_count,
            content_chunk_count = content_chunk_count,
            final_chars = text.chars().count(),
            reasoning_chars = reasoning_chars,
            finish_reason = finish.as_deref().unwrap_or("none"),
            done_sentinel = done_received,
            "LLM stream completed"
        );
        if text.is_empty() && finish.as_deref() == Some("length") && reasoning_chars > 0 {
            tracing::warn!(
                model = %self.req_config.model_id,
                reasoning_chars = reasoning_chars,
                duration_ms = duration_ms,
                "LLM stream exhausted max_tokens during reasoning before emitting any visible content"
            );
        }
        if !done_received {
            tracing::warn!(
                model = %self.req_config.model_id,
                duration_ms = duration_ms,
                "LLM stream ended without [DONE] sentinel (possibly truncated)"
            );
        }
        Ok((text, finish, usage))
    }
}

/// 从 SSE 原始字节流中按行提取完整行。
///
/// `buf` 是跨 chunk 的字节缓冲：本 chunk 追加后，按 `b'\n'` 切出所有完整行，
/// 剩余不完整行（含跨 chunk 被切断的多字节 UTF-8 字符）整体留在 `buf` 等下一个 chunk。
/// 返回每行已去除尾部 `\r`，并完成 UTF-8 解码。
///
/// 关键：UTF-8 解码只发生在「完整行」上，而非逐 chunk —— 否则 TCP 分包切在
/// 多字节字符（中文/日文 3 字节）中间时，残缺字节会被 `from_utf8_lossy` 丢成 `U+FFFD`。
fn extract_sse_lines(buf: &mut Vec<u8>, chunk: &[u8]) -> Vec<String> {
    buf.extend_from_slice(chunk);
    let mut lines = Vec::new();
    while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
        // 取出含换行符的整行字节，从 buf 移除（剩余不完整尾部留在 buf 等下一 chunk）
        let line_bytes: Vec<u8> = buf.drain(..=nl).collect();
        // 剥离行尾：必有的 `\n`，以及 CRLF 的 `\r`
        let mut end = line_bytes.len();
        if end > 0 && line_bytes[end - 1] == b'\n' {
            end -= 1;
        }
        if end > 0 && line_bytes[end - 1] == b'\r' {
            end -= 1;
        }
        // 关键：对完整行做 UTF-8 解码 —— 跨 chunk 被切断的多字节字符此时已完整，
        // 不会丢成 U+FFFD。即便遇到真正非法字节也只在该行内兜底，不污染其他行。
        lines.push(String::from_utf8_lossy(&line_bytes[..end]).into_owned());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 复现真实 bug：多字节 CJK 字符被 TCP 分包切断时，逐 chunk 解码会丢失字符。
    /// 「馬」= 0xE9 0xA6 0xAC（3 字节）。把含「馬」的 SSE 行在字节中间切成两个 chunk，
    /// 断言补全后能正确还原「馬」，且绝不出现 U+FFFD 替换符。
    #[test]
    fn extract_sse_lines_survives_multibyte_char_split_across_chunks() {
        let full: Vec<u8> = "data: {\"delta\":\"馬\"}\n".bytes().collect();
        let horse_pos = full
            .windows(3)
            .position(|w| w == [0xE9, 0xA6, 0xAC])
            .expect("测试数据应含「馬」");
        // 切在第 1 字节之后：……E9 | A6 AC……（字符被腰斩）
        let cut = horse_pos + 1;
        let chunk1 = &full[..cut];
        let chunk2 = &full[cut..];

        let mut buf = Vec::new();
        let lines1 = extract_sse_lines(&mut buf, chunk1);
        assert!(
            lines1.is_empty(),
            "未遇换行的尾部不完整行不应在本 chunk 产出（应留在 buf）"
        );

        let lines2 = extract_sse_lines(&mut buf, chunk2);
        assert_eq!(lines2.len(), 1, "第二个 chunk 补全后应产出一行");
        let line = &lines2[0];
        assert!(line.contains('馬'), "应正确还原「馬」，实际：{line:?}");
        assert!(
            !line.contains('\u{FFFD}'),
            "不得出现 U+FFFD 替换符，实际：{line:?}"
        );
    }

    /// 多行 + 跨 chunk 边界，且最后一行不完整需留 buf。
    #[test]
    fn extract_sse_lines_yields_complete_lines_and_keeps_tail() {
        let mut buf = Vec::new();
        // 一次喂入两行完整 + 一行半截
        let chunk1: Vec<u8> = "data: aaaa\ndata: bbbb\ndata: cccc".bytes().collect();
        let lines1 = extract_sse_lines(&mut buf, &chunk1);
        assert_eq!(lines1, vec!["data: aaaa", "data: bbbb"]);

        // 补全最后一行
        let chunk2: Vec<u8> = "\ndata: dddd\n".bytes().collect();
        let lines2 = extract_sse_lines(&mut buf, &chunk2);
        assert_eq!(lines2, vec!["data: cccc", "data: dddd"]);
        assert!(buf.is_empty(), "全部行完成后 buf 应清空");
    }

    /// CRLF 行尾应正确剥离 `\r`。
    #[test]
    fn extract_sse_lines_strips_cr() {
        let mut buf = Vec::new();
        let chunk: Vec<u8> = "data: hello\r\n".bytes().collect();
        let lines = extract_sse_lines(&mut buf, &chunk);
        assert_eq!(lines, vec!["data: hello"]);
    }

    /// SSE 事件分隔符统一处理：`\n\n`（Unix/LF）与 `\r\n\r\n`（CRLF）都应被切成
    /// 「内容行 + 空行」，且 `\r` 被剥净。空行在 consume_stream 中被跳过（事件边界）。
    /// 不区分平台，靠「按 `\n` 切行 + 剥 `\r`」一招通吃。
    #[test]
    fn extract_sse_lines_handles_both_lf_and_crlf_event_separators() {
        let mut buf = Vec::new();
        // 故意把 CRLF 切在两个 chunk 中间：chunk1 末尾留半个 `\r`（无 `\n`）
        let chunk1: Vec<u8> = "data: a\r".bytes().collect();
        let chunk2: Vec<u8> = "\ndata: b\r\n\r\ndata: c\n\n".bytes().collect();

        let l1 = extract_sse_lines(&mut buf, &chunk1);
        assert!(l1.is_empty(), "尾部 `\\r` 未遇 `\\n` 不应产出（留 buf）");

        let l2 = extract_sse_lines(&mut buf, &chunk2);
        // CRLF(\r\n\r\n) 与 LF(\n\n) 的空行都被切成空字符串事件分隔；所有 `\r` 已剥净
        assert_eq!(
            l2,
            vec!["data: a", "data: b", "", "data: c", ""],
            "LF 与 CRLF 应被统一切分，无残留 `\\r`"
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn build_request_headers_renders_templates_and_defaults() {
        let mut cfg = HashMap::new();
        cfg.insert("User-Agent".into(), "elab-rs/0.1".into());
        cfg.insert("x-opencode-session".into(), "{{session_id}}".into());
        cfg.insert("X-Request-Id".into(), "req-{{request_id}}".into());
        cfg.insert("X-Model".into(), "{{model}}".into());

        let headers = build_request_headers(&cfg, "sess-1", "req-2", "glm-5.3", "sk-secret");
        let map: HashMap<String, String> = headers.into_iter().collect();

        assert_eq!(map.get("User-Agent").map(String::as_str), Some("elab-rs/0.1"));
        assert_eq!(map.get("x-opencode-session").map(String::as_str), Some("sess-1"));
        assert_eq!(map.get("X-Request-Id").map(String::as_str), Some("req-req-2"));
        assert_eq!(map.get("X-Model").map(String::as_str), Some("glm-5.3"));
        assert_eq!(map.get("Authorization").map(String::as_str), Some("Bearer sk-secret"));
        assert_eq!(map.get("Content-Type").map(String::as_str), Some("application/json"));
    }

    #[test]
    fn build_request_headers_allows_overriding_or_suppressing_authorization() {
        // Azure 风格：关闭默认 Authorization，改用 api-key
        let mut azure = HashMap::new();
        azure.insert("authorization".into(), "".into());
        azure.insert("api-key".into(), "{{api_key}}".into());
        let headers = build_request_headers(&azure, "s", "r", "gpt-4o", "az-key");
        assert!(
            !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization")),
            "Authorization 设为 empty 时应被省略"
        );
        assert!(headers.iter().any(|(k, v)| k == "api-key" && v == "az-key"));

        // 自定义 Authorization 方案
        let mut custom = HashMap::new();
        custom.insert("Authorization".into(), "CustomToken {{api_key}}".into());
        let headers2 = build_request_headers(&custom, "s", "r", "m", "tok-1");
        let auth_entries: Vec<&String> = headers2
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("authorization"))
            .map(|(_, v)| v)
            .collect();
        assert_eq!(auth_entries, vec!["CustomToken tok-1"]);
    }

    #[test]
    fn build_endpoint_url_handles_default_and_azure_paths() {
        assert_eq!(
            build_endpoint_url("https://api.deepseek.com/v1/", "/chat/completions", "deepseek-chat"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            build_endpoint_url(
                "https://my.openai.azure.com",
                "/openai/deployments/{{model}}/chat/completions?api-version=2024-10-21",
                "gpt-4o"
            ),
            "https://my.openai.azure.com/openai/deployments/gpt-4o/chat/completions?api-version=2024-10-21"
        );
    }

    #[test]
    fn chat_request_body_deduplicates_reserved_keys_from_extra_params() {
        let history = vec![LlmMessage::user("hi")];
        let extra = json!({
            "temperature": 0.5,
            "stream": true,
            "model": "should-be-ignored",
            "max_tokens": 1024
        });
        let body = ChatRequestBody {
            model: "deepseek-chat",
            messages: MessagesRef { system: "sys", history: &history },
            response_format: None,
            extra_params: &extra,
            stream: true,
        };
        let serialized = serde_json::to_string(&body).expect("serialize body");
        assert_eq!(
            serialized.matches("\"stream\":").count(),
            1,
            "stream 不应重复出现：{serialized}"
        );
        assert_eq!(
            serialized.matches("\"model\":").count(),
            1,
            "model 不应重复出现：{serialized}"
        );
        let parsed: serde_json::Value = serde_json::from_str(&serialized).unwrap();
        assert_eq!(parsed["model"], "deepseek-chat");
        assert_eq!(parsed["temperature"], 0.5);
        assert_eq!(parsed["max_tokens"], 1024);
        assert_eq!(parsed["stream_options"]["include_usage"], true);
    }
}
