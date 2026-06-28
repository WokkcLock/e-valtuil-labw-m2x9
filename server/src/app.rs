use crate::middleware::trace::trace_id_middleware;
use crate::modules::auth::routes::auth_routes;
use crate::modules::novel::routes::novel_routes;
use crate::modules::reader::routes::reader_routes;
use crate::modules::task_man::routes::task_man_routes;
use crate::state::AppState;
use axum::Router;
use axum::body::Body;
use axum::http::header::HeaderName;
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tower::ServiceBuilder;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa_scalar::{Scalar, Servable};

mod health {
    use crate::error::ApiResponse;
    use crate::state::AppState;
    use axum::extract::State;
    use axum::response::Response;
    use serde_json::json;

    pub async fn health_check(State(_state): State<AppState>) -> Response {
        ApiResponse::success_with(json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
        }))
    }
}

/// SPA fallback: returns index.html for any unmatched route so that
/// client-side routing (Vue Router history mode) works correctly.
async fn spa_fallback() -> Response {
    match tokio::fs::read("web/dist/index.html").await {
        Ok(bytes) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            Body::from(bytes),
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "Not Found").into_response(),
    }
}

pub fn build_router(state: AppState) -> Router {
    let api_v1 = Router::new()
        .route("/health", get(health::health_check))
        .merge(auth_routes())
        .merge(novel_routes())
        .merge(reader_routes())
        .merge(task_man_routes())
        .with_state(state.clone());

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

    let mut router = Router::new().nest("/api/v1", api_v1);

    // OpenAPI 文档：
    // - `/api-docs`：Scalar 在线浏览 UI（spec 内联在 HTML 中，单路由即可）
    // - `/api-docs/openapi.json`：原始 OpenAPI 3.0 spec，便于程序化消费 / 导入其他工具
    let scalar_router: Router<AppState> =
        Router::new().merge(Scalar::with_url("/api-docs", crate::ApiDoc::openapi()));
    router = router.merge(scalar_router).route(
        "/api-docs/openapi.json",
        get(|| async { axum::Json(crate::ApiDoc::openapi()) }),
    );

    // Serve static files from web/dist/ if the directory exists
    if std::path::Path::new("web/dist").is_dir() {
        // Serve compiled JS/CSS assets
        router = router.nest_service("/assets", ServeDir::new("web/dist/assets"));

        // Serve favicon / vite svg if present
        if std::path::Path::new("web/dist/vite.svg").exists() {
            router = router.nest_service("/vite.svg", ServeFile::new("web/dist/vite.svg"));
        }

        // SPA fallback: serve index.html for all unmatched routes
        router = router.fallback(spa_fallback);
    } else {
        tracing::warn!("No static files found at web/dist/ — running in API-only mode");
    }

    router
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::rate_limit::rate_limit_middleware,
        ))
        // trace_id middleware 放在 rate_limit 之外（更外层），
        // 后 .layer() 的先执行：让限流日志也带 trace_id（Task 3 顾虑）。
        .layer(axum::middleware::from_fn(trace_id_middleware))
        .layer(
            ServiceBuilder::new()
                .layer(TraceLayer::new_for_http())
                .layer(cors),
        )
        .with_state(state)
}
