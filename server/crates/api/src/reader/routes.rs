use axum::Router;
use axum::routing::{get, put};

use super::handlers;
use crate::state::AppState;

pub fn reader_routes() -> Router<AppState> {
    Router::new()
        .route("/novels/{novel_id}/toc", get(handlers::get_toc))
        .route("/translation/chapter/{chapter_id}", get(handlers::get_chapter_translation))
        .route("/novels/{novel_id}/progress", get(handlers::get_progress))
        .route(
            "/novels/{novel_id}/progress",
            put(handlers::update_progress),
        )
}
