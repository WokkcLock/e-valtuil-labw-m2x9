use axum::Router;
use axum::routing::get;
use crate::state::AppState;
use crate::modules::auth::routes::auth_routes;
use crate::modules::novel::routes::novel_routes;
use crate::modules::reader::routes::reader_routes;
use crate::modules::translation::routes::translation_routes;

mod health {
    use axum::extract::State;
    use axum::response::Response;
    use crate::error::ApiResponse;
    use crate::state::AppState;
    use serde_json::json;

    pub async fn health_check(State(_state): State<AppState>) -> Response {
        ApiResponse::success_with(json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
        }))
    }
}

pub fn build_router(state: AppState) -> Router {
    let api_v1 = Router::new()
        .route("/health", get(health::health_check))
        .merge(auth_routes())
        .merge(novel_routes())
        .merge(reader_routes())
        .merge(translation_routes())
        .with_state(state.clone());

    Router::new()
        .nest("/api/v1", api_v1)
        .with_state(state)
}
