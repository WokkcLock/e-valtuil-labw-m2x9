use axum::Router;
use axum::routing::{delete, get, post};

use super::handlers;
use crate::state::AppState;

/// 任务管理路由（RESTful 资源化）。
///
/// 资源语义：
/// - POST   /tasks          建任务（原 /translation/start）
/// - GET    /tasks          列表
/// - GET    /tasks/{id}     详情 + 进度
/// - POST   /tasks/{id}/cancel 取消
/// - DELETE /tasks/{id}     删除记录
///
/// 注：路径参数使用 axum 0.8 的 `{id}` 风格（与 novel/reader routes 一致）。
pub fn task_man_routes() -> Router<AppState> {
    Router::new()
        .route("/tasks", post(handlers::start))
        .route("/tasks/page", get(handlers::task_page_list))
        .route("/tasks/{id}", get(handlers::detail))
        .route("/tasks/{id}/cancel", post(handlers::cancel))
        .route("/tasks/{id}", delete(handlers::delete))
}
