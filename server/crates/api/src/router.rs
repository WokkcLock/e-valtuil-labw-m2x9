use crate::admin::routes::admin_routes;
use crate::auth::routes::auth_routes;
use crate::llm::routes::llm_routes;
use crate::middleware::trace::trace_id_middleware;
use crate::novel::routes::novel_routes;
use crate::openapi::ApiDoc;
use crate::pipeline::routes::pipeline_routes;
use crate::reader::routes::reader_routes;
use crate::state::AppState;
use crate::task_man::routes::task_man_routes;
use axum::Router;
use axum::http::header::HeaderName;
use axum::http::{Method, header};
use axum::routing::get;
use tower::ServiceBuilder;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa_scalar::{Scalar, Servable};

mod health {
    use crate::state::AppState;
    use axum::extract::State;
    use axum::response::Response;
    use common::error::ApiResponse;
    use serde_json::json;

    pub async fn health_check(State(_state): State<AppState>) -> Response {
        ApiResponse::success_with(json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
        }))
    }
}

/// 组装 `/api/v1`、`/api-docs` 和 `/api-docs/openapi.json` 路由（不含 SPA 静态托管与外层中间件）。
pub fn build_api_routes(state: AppState) -> Router<AppState> {
    let api_v1 = Router::new()
        .route("/health", get(health::health_check))
        .merge(auth_routes())
        .merge(admin_routes())
        .merge(novel_routes())
        .merge(pipeline_routes())
        .merge(llm_routes())
        .merge(reader_routes())
        .merge(task_man_routes())
        .with_state(state);

    let scalar_router: Router<AppState> =
        Router::new().merge(Scalar::with_url("/api-docs", ApiDoc::openapi()));

    Router::new()
        .nest("/api/v1", api_v1)
        .merge(scalar_router)
        .route(
            "/api-docs/openapi.json",
            get(|| async { axum::Json(ApiDoc::openapi()) }),
        )
}

/// 给路由器统一挂载限流、trace_id、HTTP 日志、CORS 与 `AppState`。
pub fn with_api_layers(router: Router<AppState>, state: AppState) -> Router {
    let cors = if state.config.app_cors_allow_any {
        CorsLayer::new()
            .allow_origin(Any)
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
            ])
            .allow_headers([
                header::CONTENT_TYPE,
                HeaderName::from_static("x-requested-with"),
            ])
    } else {
        let origin: axum::http::HeaderValue = state
            .config
            .app_base_url
            .parse()
            .expect("APP_BASE_URL must be a valid URL for CORS");
        CorsLayer::new()
            .allow_origin(origin)
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
            ])
            .allow_headers([
                header::CONTENT_TYPE,
                HeaderName::from_static("x-requested-with"),
            ])
    };

    router
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::rate_limit::rate_limit_middleware,
        ))
        .layer(axum::middleware::from_fn(trace_id_middleware))
        .layer(
            ServiceBuilder::new()
                .layer(TraceLayer::new_for_http())
                .layer(cors),
        )
        .with_state(state)
}

/// 纯 API 路由器（用于契约集成测试或纯 API 模式）。
pub fn build_api_router(state: AppState) -> Router {
    with_api_layers(build_api_routes(state.clone()), state)
}
