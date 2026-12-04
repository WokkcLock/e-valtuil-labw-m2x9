use api::{AppState, build_api_routes, with_api_layers};
use axum::Router;
use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use tower_http::services::{ServeDir, ServeFile};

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
    let mut router = build_api_routes(state.clone());

    if std::path::Path::new("web/dist").is_dir() {
        router = router.nest_service("/assets", ServeDir::new("web/dist/assets"));

        if std::path::Path::new("web/dist/vite.svg").exists() {
            router = router.nest_service("/vite.svg", ServeFile::new("web/dist/vite.svg"));
        }

        router = router.fallback(spa_fallback);
    } else {
        tracing::warn!("No static files found at web/dist/ — running in API-only mode");
    }

    with_api_layers(router, state)
}
