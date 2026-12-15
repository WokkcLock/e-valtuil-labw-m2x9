//! 设置页 LLM 配置路由：/api/v1/llm/*。

use axum::Router;
use axum::routing::{get, post, put};

use super::handlers;
use crate::state::AppState;

pub fn llm_routes() -> Router<AppState> {
    Router::new()
        .route("/llm/api-types", get(handlers::list_api_types))
        .route(
            "/llm/providers",
            get(handlers::list_providers).post(handlers::create_provider),
        )
        .route(
            "/llm/providers/{id}",
            put(handlers::update_provider).delete(handlers::delete_provider),
        )
        .route("/llm/providers/{id}/test", post(handlers::test_provider))
        .route("/llm/bindings", get(handlers::list_bindings))
        .route(
            "/llm/bindings/{pipeline_name}",
            put(handlers::put_bindings),
        )
}
