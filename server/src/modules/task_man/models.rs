use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

/// POST /tasks：创建任务的请求体。
#[derive(Debug, Deserialize, ToSchema)]
pub struct StartBody {
    /// 要翻译的小说 ID
    pub novel_id: String,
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
