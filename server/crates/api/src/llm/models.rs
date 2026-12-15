//! 设置页 LLM 配置接口的 DTO。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use utoipa::ToSchema;

/// 新建 / 更新 provider 的请求体。更新时 `api_key` 留空表示沿用已存的 key。
///
/// `models` 是 model 级覆盖，结构与 TOML 的 `[providers.*.models.<name>]` 同构：
/// `{ extra_params, headers, response_format }`。
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ProviderBody {
    /// 显示名（同一用户内唯一）
    pub name: String,
    /// 接口类型：openai_chat / openai_responses / anthropic；留空默认 openai_chat。
    /// 类型必须在配置 `[llm.api_types]` 中开启（见 GET /llm/api-types），否则拒绝保存
    #[serde(default)]
    pub kind: String,
    pub base_url: String,
    /// 新建必填；更新时留空表示沿用已存 key
    #[serde(default)]
    pub api_key: String,
    /// Chat 接口相对路径，默认 `/chat/completions`
    #[serde(default)]
    pub chat_path: Option<String>,
    /// provider 级自定义请求头（支持 `{{session_id}}` / `{{request_id}}` / `{{model}}` / `{{api_key}}` 占位符）
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// 默认 20 秒
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    /// 是否启用流式（SSE）响应，默认 false
    #[serde(default)]
    pub stream: Option<bool>,
    pub default_model: String,
    /// 默认 0.3
    #[serde(default)]
    pub default_temperature: Option<f32>,
    /// model 级覆盖（原始 JSON，结构见类型注释）
    #[serde(default)]
    pub models: HashMap<String, serde_json::Value>,
    /// 每分钟请求数上限，不传不限
    #[serde(default)]
    pub rate_limit_per_min: Option<u32>,
    /// 并发请求数上限，不传不限
    #[serde(default)]
    pub max_concurrency: Option<u32>,
}

/// 这条 provider 正在被哪个 (流水线, 槽位) 装载。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProviderBindingRef {
    pub pipeline_name: String,
    pub slot: String,
}

/// 一条 provider（api_key 只回脱敏值）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProviderItem {
    pub id: String,
    pub name: String,
    /// openai_chat / openai_responses / anthropic
    pub kind: String,
    /// 这条 provider 的接口类型是否在配置 `[llm.api_types]` 中开启；false 时不能保存 / 测试 / 装载（存量行保留）
    pub enabled: bool,
    pub base_url: String,
    /// 脱敏 key：只保留末 4 位
    pub api_key_masked: String,
    pub chat_path: String,
    pub headers: HashMap<String, String>,
    pub timeout_seconds: u64,
    pub stream: bool,
    pub default_model: String,
    pub default_temperature: f32,
    /// model 级覆盖（原始 JSON）
    pub models: HashMap<String, serde_json::Value>,
    pub rate_limit_per_min: Option<u32>,
    pub max_concurrency: Option<u32>,
    /// 可供装载的 model：default_model 在首位，其余为 `models` 的 key
    pub model_options: Vec<String>,
    /// 正在装载这条 provider 的 (流水线, 槽位)
    pub bindings: Vec<ProviderBindingRef>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// GET /llm/providers 的响应。
#[derive(Debug, Serialize, ToSchema)]
pub struct ProviderListResponse {
    /// 当前用户的 provider，按名称排序
    pub items: Vec<ProviderItem>,
}

/// GET /llm/api-types 的一项：一种 provider 接口类型及其开关状态（来自配置 `[llm.api_types]`）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ApiTypeItem {
    /// openai_chat / openai_responses / anthropic
    pub kind: String,
    /// 为 true 时设置页可以新建该类型的 provider 并装载
    pub enabled: bool,
}

/// GET /llm/api-types 的响应。
#[derive(Debug, Serialize, ToSchema)]
pub struct ApiTypeListResponse {
    /// 全部接口类型，顺序固定
    pub items: Vec<ApiTypeItem>,
}

/// POST /llm/providers/{id}/test 的响应：对 default_model 发一次最小补全。
#[derive(Debug, Serialize, ToSchema)]
pub struct TestResponse {
    /// 请求是否成功返回
    pub ok: bool,
    /// 实际测试的 model
    pub model: String,
    /// 成功时的往返耗时
    pub latency_ms: Option<u64>,
    /// 失败原因
    pub error: Option<String>,
}

/// 一条装载记录：某流水线的某槽位用了哪条 provider 的哪个 model。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BindingItem {
    pub pipeline_name: String,
    /// 槽位 key，见 /pipelines 的 `slots`
    pub slot: String,
    pub provider_id: Option<String>,
    /// None = 用 provider 的 default_model
    pub model: Option<String>,
}

/// GET /llm/bindings 的响应。
#[derive(Debug, Serialize, ToSchema)]
pub struct BindingListResponse {
    pub items: Vec<BindingItem>,
}

/// PUT /llm/bindings/{pipeline_name} 的单项。
#[derive(Debug, Deserialize, ToSchema)]
pub struct BindingInput {
    /// 槽位 key
    pub slot: String,
    /// 当前用户的 provider ID
    pub provider_id: String,
    /// 留空 = provider 的 default_model
    #[serde(default)]
    pub model: Option<String>,
}

/// PUT /llm/bindings/{pipeline_name} 的请求体：整条流水线的装载全量替换，未提及的槽位视为清空。
#[derive(Debug, Deserialize, ToSchema)]
pub struct PutBindingsBody {
    pub items: Vec<BindingInput>,
}
