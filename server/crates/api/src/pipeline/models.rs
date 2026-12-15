use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// 流水线的一个 LLM 槽位：装载时每个槽位各选一条 provider（和 model）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PipelineSlot {
    /// 槽位 key，PUT /llm/bindings/{pipeline_name} 时原样回传
    pub key: String,
    /// 中文名
    pub label: String,
    /// 这个槽位做什么
    pub description: String,
}

/// 一条已注册的翻译流水线。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PipelineItem {
    /// 流水线名称（创建任务时作为 `pipeline_name` 传入）
    pub name: String,
    /// 策略说明
    pub description: String,
    /// 是否包含可单独运行的预分析阶段（能接 `analyze` 模式的任务）
    pub supports_analysis: bool,
    /// 这条流水线需要的 LLM 槽位
    pub slots: Vec<PipelineSlot>,
    /// 当前用户是否已给每个槽位都装载了 provider（未就绪的流水线不能创建任务）
    pub configured: bool,
}

/// GET /pipelines 的响应。
#[derive(Debug, Serialize, ToSchema)]
pub struct PipelineListResponse {
    /// 默认选中的流水线名（固定为 `bootstrap_qa`）：前端新建任务时的默认下拉项
    pub active: String,
    /// 已注册的流水线，按名称排序
    pub items: Vec<PipelineItem>,
}

/// GET /novels/{novel_id}/glossary 的查询参数。
#[derive(Debug, Deserialize, IntoParams)]
pub struct GlossaryQuery {
    /// 看哪条流水线预分析出的术语；不传时用服务的默认流水线
    pub pipeline: Option<String>,
}

/// 一条术语。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct GlossaryTerm {
    /// 原文写法；纯说明类条目（如文风提示）为空字符串
    pub source: String,
    /// 固定译文，可能为空
    pub target: String,
    /// 补充说明，可能为空
    pub note: String,
    /// 来源：`pipeline`（该流水线预分析得到）/ `user` / `manual`
    pub origin: String,
    /// 术语类型（仅用户术语有）：person / place / term / style / alias
    pub term_type: Option<String>,
}

/// GET /novels/{novel_id}/glossary 的响应。
#[derive(Debug, Serialize, ToSchema)]
pub struct GlossaryResponse {
    /// 小说 ID
    pub novel_id: String,
    /// `terms` 来自哪条流水线
    pub pipeline: String,
    /// 该流水线预分析（“训练”）得到的术语
    pub terms: Vec<GlossaryTerm>,
    /// 用户手工维护的术语：所有流水线翻译时都会遵守，并且优先于同原文的提取术语
    pub user_terms: Vec<GlossaryTerm>,
}
