use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

/// POST /tasks：创建精翻任务的请求体。
#[derive(Debug, Deserialize, ToSchema)]
pub struct StartBody {
    pub novel_id: String,
}

/// GET /tasks：分页查询参数。
#[derive(Debug, Deserialize, IntoParams)]
pub struct ListQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}
