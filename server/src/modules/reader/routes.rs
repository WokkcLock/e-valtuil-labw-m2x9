use axum::routing::{get, put};
use axum::Router;

use crate::state::AppState;
use super::handlers;

pub fn reader_routes() -> Router<AppState> {
    Router::new()
        .route("/novels/{novel_id}/toc", get(handlers::get_toc))
        .route("/novels/{novel_id}/segments", get(handlers::get_segment))
        .route("/novels/{novel_id}/progress", get(handlers::get_progress))
        .route("/novels/{novel_id}/progress", put(handlers::update_progress))
}
