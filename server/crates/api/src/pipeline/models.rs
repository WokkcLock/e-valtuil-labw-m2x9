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

/// 流水线自声明的一个可单独运行的动作（任务的 `mode` 取它的 `key`）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PipelineAction {
    /// 动作键：POST /tasks 的 `mode` 传它
    pub key: String,
    /// 中文名
    pub label: String,
    /// 做什么
    pub description: String,
}

/// 流水线自声明的能力。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PipelineCapabilities {
    /// 有术语表可看（GET …/pipelines/{pipeline_name}/glossary）
    pub glossary: bool,
    /// 术语表可编辑（PUT / DELETE）；只读流水线写入会得到 400 `glossary_read_only`
    pub glossary_editable: bool,
}

/// 一条已注册的翻译流水线。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PipelineItem {
    /// 流水线名称（创建任务时作为 `pipeline_name` 传入）
    pub name: String,
    /// 策略说明
    pub description: String,
    /// 可以单独运行动作（除 translate / retranslate 之外的任务模式）
    pub actions: Vec<PipelineAction>,
    /// 流水线自声明的能力
    pub capabilities: PipelineCapabilities,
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

/// 阅读接口的 `pipeline` 查询参数：看哪条流水线的译文。
#[derive(Debug, Deserialize, IntoParams)]
pub struct PipelineQuery {
    /// 流水线名；不传或留空时用这本书的主流水线（没有译文时为默认流水线）
    pub pipeline: Option<String>,
}

/// 一条术语。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct GlossaryTerm {
    /// 用户术语的 id（PUT 时回传可改那条）；流水线产出的术语为空字符串
    pub id: String,
    /// 原文写法
    pub source: String,
    /// 固定译文
    pub target: String,
    /// 补充说明，可能为空
    pub note: Option<String>,
    /// 来源：`pipeline`（该流水线产出）/ `user`
    pub origin: String,
}

impl From<translate::pipeline::GlossaryTerm> for GlossaryTerm {
    fn from(term: translate::pipeline::GlossaryTerm) -> Self {
        Self {
            id: term.id,
            source: term.source,
            target: term.target,
            note: term.note,
            origin: term.origin,
        }
    }
}

/// PUT …/pipelines/{pipeline_name}/glossary 的请求体。
#[derive(Debug, Deserialize, ToSchema)]
pub struct GlossaryTermInput {
    /// 带上则修改这条用户术语；不带则按原文去重后追加
    pub id: Option<String>,
    /// 原文写法（必填）
    pub source: String,
    /// 固定译文（必填）
    pub target: String,
    /// 补充说明
    pub note: Option<String>,
}

/// GET /novels/{novel_id}/pipelines/{pipeline_name}/glossary 的响应。
#[derive(Debug, Serialize, ToSchema)]
pub struct GlossaryResponse {
    /// 小说 ID
    pub novel_id: String,
    /// `terms` 来自哪条流水线
    pub pipeline: String,
    /// 用户术语在前、流水线产出的术语在后
    pub terms: Vec<GlossaryTerm>,
    /// 是否可编辑；false 时 PUT / DELETE 都回 400 `glossary_read_only`
    pub editable: bool,
}
