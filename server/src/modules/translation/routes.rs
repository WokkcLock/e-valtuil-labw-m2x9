use axum::Router;
use axum::routing::{delete, get, post};

use crate::state::AppState;

use super::service;

/// premium 精翻服务化路由。
/// 注：路径参数使用 axum 0.8 的 `{id}` 风格（与 novel/reader routes 一致）。
pub fn translation_routes() -> Router<AppState> {
    Router::new()
        .route("/translation/start", post(service::start))
        .route("/translation/jobs", get(service::list))
        .route("/translation/jobs/{id}", get(service::detail))
        .route("/translation/jobs/{id}/cancel", post(service::cancel))
        .route("/translation/jobs/{id}", delete(service::delete))
}
