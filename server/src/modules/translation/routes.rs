use axum::routing::post;
use axum::Router;

use crate::state::AppState;
use super::handlers;

pub fn translation_routes() -> Router<AppState> {
    Router::new()
        .route("/translation/instant", post(handlers::instant_translate))
}
