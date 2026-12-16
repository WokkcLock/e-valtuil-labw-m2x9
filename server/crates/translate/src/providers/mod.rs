pub mod openai_chat;
pub mod openai_responses;

use common::config::ProviderKind;
use crate::llm_client::{LlmClientRequestConfig, LlmMessage};
use serde::Deserialize;

/// OpenAI 兼容 API 返回的 token 用量
#[derive(Default, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: u32,
    #[serde(default)]
    pub completion_tokens: u32,
    #[serde(default)]
    pub total_tokens: u32,
    #[serde(default)]
    pub prompt_tokens_details: PromptTokensDetails,
    #[serde(default)]
    pub completion_tokens_details: CompletionTokensDetails,
}

#[derive(Default, Deserialize)]
pub struct PromptTokensDetails {
    #[serde(default)]
    pub cached_tokens: u32,
}

#[derive(Default, Deserialize)]
pub struct CompletionTokensDetails {
    #[serde(default)]
    pub reasoning_tokens: u32,
}

/// LLM 返回了非 "stop" 的异常 finish_reason。
/// 本期仅实现 Length；未来 ContentFilter 等在此枚举扩展即可，
/// 无需改动 LlmProviderError 其他变体或 LlmClient 主 match 骨架（OCP）。
#[derive(Debug, thiserror::Error)]
pub enum AbnormalFinishReason {
    /// finish_reason=length：因最大长度被截断，携带已生成的部分文本。
    /// 由 LlmClient 续写拼接，不向上层暴露。
    #[error("finish_reason=length")]
    Length(String),

    // —— 未来扩展（本期不实现，仅预留位置）——
    // #[error("finish_reason=content_filter")]
    // ContentFilter { partial: String },
}

#[derive(Debug, thiserror::Error)]
pub enum LlmProviderError {
    /// 请求体序列化失败（输入不合法）。
    #[error("LLM request body serialize failed: {0}")]
    RequestSerialize(#[from] serde_json::Error),

    /// 网络层错误：连接失败 / 超时 / 读响应体失败。
    /// 显示时拼接 source 链：reqwest 顶层文案只有 "error sending request for url (...)"，
    /// 超时 / 连接被重置等真实原因在 source 里。
    #[error("LLM network request failed: {}", error_chain_text(.0))]
    Network(#[from] reqwest::Error),

    /// API 返回非 2xx，保留状态码供上层重试判断
    #[error("LLM API error: status={status}, body={body}")]
    HttpStatus { status: u16, body: String },

    /// 响应 JSON 解析失败。body 为调用方提供的预览文本，便于排查。
    #[error("LLM response parse failed: {source}, body={body}")]
    ResponseParse {
        source: serde_json::Error,
        body: String,
    },

    /// 异常 finish_reason（聚合入口）
    #[error("abnormal finish: {0}")]
    AbnormalFinish(AbnormalFinishReason),

    /// 续写累积长度超过安全上限，防 LLM 死循环。
    /// 参数为触发上限的阈值（MAX_CONTINUATION_CHARS），非实际累积长度。
    #[error("LLM continuation exceeded {0} chars")]
    ContinuationExceeded(usize),

    /// 续写轮次超过上限，防 LLM 无限续写。
    /// 参数为轮次上限（MAX_CONTINUATION_ROUNDS）。
    #[error("LLM continuation exceeded {0} rounds")]
    ContinuationRoundsExceeded(usize),

    /// provider 类型在 `[llm.api_types]` 里已打开，但对应实现尚未接入
    /// （目前只有 `openai_chat` 有实现）。不可重试。
    #[error("provider type '{}' is not implemented yet", kind.as_str())]
    Unsupported { kind: ProviderKind },

    /// 调用被任务的 CancellationToken 取消：进行中的请求已丢弃，不再重试。
    #[error("LLM request cancelled")]
    Cancelled,
}

impl LlmProviderError {
    /// 重试决策依据：仅网络错误与 5xx/429 值得重试。
    pub fn is_retryable(&self) -> bool {
        match self {
            LlmProviderError::Network(_) => true,
            LlmProviderError::HttpStatus { status, .. } => *status >= 500 || *status == 429,
            _ => false,
        }
    }
}

/// 逐层拼接 source 链（`顶层: 原因: 更底层原因`），让日志直接显示 "operation timed out" 这类真实原因。
pub(crate) fn error_chain_text(err: &(dyn std::error::Error + 'static)) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, thiserror::Error)]
    #[error("send failed")]
    struct Top(#[source] Leaf);

    #[derive(Debug, thiserror::Error)]
    #[error("{0}")]
    struct Leaf(&'static str);

    #[test]
    fn error_chain_text_appends_every_source() {
        assert_eq!(
            error_chain_text(&Top(Leaf("operation timed out"))),
            "send failed: operation timed out"
        );
        assert_eq!(error_chain_text(&Leaf("x")), "x");
    }
}

/// 一次 provider 请求的执行配置。client 按 Phase 构造，借用 LlmRequest 的数据。
pub struct ProviderExecConfig<'a> {
    pub response_format: ResponseFormatSpec<'a>,
    /// 合并后的 extra_params（config ⊕ agent overlay）
    pub extra_params: &'a serde_json::Value,
}

/// response_format 的具体形态。Phase 1 用 JsonSchema；Phase 2 续写用 None。
pub enum ResponseFormatSpec<'a> {
    None,
    /// 本期 client 不构造此变体（续写路径用 None，strict 用 JsonSchema）。
    /// 预留给未来「不续写的单次结构化」场景（provider 已支持构造）。
    JsonObject,
    /// json_schema strict：schema 借用 LlmRequest.schema，不 clone
    JsonSchema { schema: &'a serde_json::Value },
}

/// 运行时 LLM 后端实例枚举
pub enum LlmProvider {
    OpenAIChat(openai_chat::OpenAIChatProvider),
    /// 配置开关允许、但实现尚未接入的 provider 类型（`openai_responses` / `anthropic`）。
    /// 可以创建和装载，但每次调用返回 `Unsupported` 错误，而不是 panic。
    Unsupported(ProviderKind),
}

impl LlmProvider {
    /// 发送一次请求。system 与 history 分离：system 按 Phase 切换，history 借用续写。
    pub async fn execute(
        &self,
        system: &str,
        history: &Vec<LlmMessage>,
        cfg: &ProviderExecConfig<'_>,
    ) -> Result<String, LlmProviderError> {
        match self {
            LlmProvider::OpenAIChat(p) => p.execute(system, history, cfg).await,
            LlmProvider::Unsupported(kind) => Err(LlmProviderError::Unsupported { kind: *kind }),
        }
    }

    pub fn build(req_config: LlmClientRequestConfig) -> Self {
        match req_config.req_type {
            ProviderKind::OpenaiChat => LlmProvider::OpenAIChat(openai_chat::OpenAIChatProvider::new(req_config)),
            kind @ (ProviderKind::OpenaiResponses | ProviderKind::Anthropic) => LlmProvider::Unsupported(kind),
        }
    }
}
