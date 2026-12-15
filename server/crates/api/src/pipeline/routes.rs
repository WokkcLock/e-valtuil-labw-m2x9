use axum::Router;
use axum::routing::{delete, get};

use super::handlers;
use crate::state::AppState;

/// 流水线相关路由：列出可用的流水线；按 (书, 流水线) 读写术语表。
pub fn pipeline_routes() -> Router<AppState> {
    Router::new()
        .route("/pipelines", get(handlers::list_pipelines))
        .route(
            "/novels/{novel_id}/pipelines/{pipeline_name}/glossary",
            get(handlers::get_glossary).put(handlers::put_glossary_term),
        )
        .route(
            "/novels/{novel_id}/pipelines/{pipeline_name}/glossary/{term_id}",
            delete(handlers::delete_glossary_term),
        )
}
