use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// POST /tasks：创建任务的请求体。
#[derive(Debug, Deserialize, ToSchema)]
pub struct StartBody {
    /// 要翻译的小说 ID
    pub novel_id: String,
    /// 指定翻译流水线（如 `bootstrap_qa`、`jsonl_window`），必填；可选值见 GET /pipelines
    #[serde(default)]
    pub pipeline_name: Option<String>,
    /// 运行模式：`translate`（默认，只译待翻译章节）/ `retranslate`（清掉本流水线已有译文后整本重译）/ 流水线声明的动作 key（见 GET /pipelines 的 actions[]）
    #[serde(default)]
    pub mode: Option<String>,
}

/// POST /tasks 的响应。
#[derive(Debug, Serialize, ToSchema)]
pub struct StartResponse {
    /// 任务 ID（新建的，或被复用的已有任务）
    pub job_id: String,
    /// 任务当前状态
    pub status: String,
    /// 任务实际使用的流水线
    pub pipeline_name: String,
    /// 任务的运行模式：translate / retranslate / 动作 key
    pub mode: String,
    /// true 表示返回的是已有的活跃任务，没有新建
    pub reused: bool,
}

/// 任务进度。`done / total` 的含义由 `unit` 决定：`block`（块与脚注）、`round`（术语提取轮次）、`section`（旧任务）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TaskProgress {
    /// 进度单位
    pub unit: String,
    /// 已完成数
    pub done: i64,
    /// 总数；流水线还没上报时为 0
    pub total: i64,
}

/// 任务详情（GET /tasks/{id}）。
#[derive(Debug, Serialize, ToSchema)]
pub struct TaskDetail {
    /// 任务 ID
    pub job_id: String,
    /// 任务状态：queued / running / done / cancelled / failed
    pub status: String,
    /// 小说 ID
    pub novel_id: String,
    /// 任务实际使用的流水线名称
    pub pipeline_name: String,
    /// 运行模式：translate / retranslate / 流水线自声明的动作 key
    pub mode: String,
    /// 流水线自己上报的当前阶段（如 bootstrap_qa 的 `bootstrap` / `translate` / `finalize`）；尚未开始时为空串
    pub stage: String,
    /// 创建时间（Unix 秒）
    pub created_at: i64,
    /// 最近更新时间（Unix 秒）
    pub updated_at: i64,
    /// 翻译进度
    pub progress: TaskProgress,
}

/// 任务列表项（GET /tasks/page）。
#[derive(Debug, Serialize, ToSchema)]
pub struct TaskListItem {
    /// 任务 ID
    pub job_id: String,
    /// 小说 ID
    pub novel_id: String,
    /// 小说标题；小说已被删除时为 null
    pub novel_title: Option<String>,
    /// 任务状态：queued / running / bootstrap / translating / done / cancelled / failed
    pub status: String,
    /// 任务实际使用的流水线名称
    pub pipeline_name: String,
    /// 运行模式：translate / retranslate / 流水线自声明的动作 key
    pub mode: String,
    /// 流水线自己上报的当前阶段（如 bootstrap_qa 的 `bootstrap` / `translate` / `finalize`）；尚未开始时为空串
    pub stage: String,
    /// 创建时间（Unix 秒）
    pub created_at: i64,
    /// 最近更新时间（Unix 秒）
    pub updated_at: i64,
    /// 翻译进度
    pub progress: TaskProgress,
}

/// GET /tasks/page 的响应。
#[derive(Debug, Serialize, ToSchema)]
pub struct TaskListResponse {
    /// 页码（从 1 开始）
    pub page: i64,
    /// 每页条数
    pub per_page: i64,
    /// 任务总数
    pub total: i64,
    /// 当前页的任务，最新的在前
    pub items: Vec<TaskListItem>,
}

/// GET /tasks：分页查询参数。
#[derive(Debug, Deserialize, IntoParams)]
pub struct ListQuery {
    /// 页码（从 1 开始，默认 1）
    pub page: Option<i64>,
    /// 每页条数（1-100，默认 20）
    pub per_page: Option<i64>,
    /// 按小说 ID 过滤（可选，不传则返回当前用户所有小说的任务）
    pub novel_id: Option<String>,
}
