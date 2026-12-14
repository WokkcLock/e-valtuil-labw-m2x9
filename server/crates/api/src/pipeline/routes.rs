use axum::Router;
use axum::routing::get;

use super::handlers;
use crate::state::AppState;

/// 流水线相关路由：列出可用的流水线、查看某本书的术语表。
pub fn pipeline_routes() -> Router<AppState> {
    Router::new()
        .route("/pipelines", get(handlers::list_pipelines))
        .route("/novels/{novel_id}/glossary", get(handlers::glossary))
}
