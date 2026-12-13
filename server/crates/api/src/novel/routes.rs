use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{delete, get, patch, post};

use super::handlers;
use crate::state::AppState;

pub fn novel_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/novels/upload",
            post(handlers::upload_novel).layer(DefaultBodyLimit::max(100 * 1024 * 1024)),
        )
        .route("/novels", get(handlers::list_novels))
        .route("/novels/{novel_id}", get(handlers::get_novel))
        .route("/novels/{novel_id}", delete(handlers::delete_novel))
        .route("/novels/{novel_id}/download", get(handlers::download_novel))
        .route("/novels/{novel_id}/cover", get(handlers::get_cover))
        .route(
            "/novels/{novel_id}/assets/{asset_name}",
            get(handlers::get_novel_asset),
        )
        .route("/novels/{novel_id}/folder", patch(handlers::move_to_folder))
        .route("/folders", post(handlers::create_folder))
        .route("/folders", get(handlers::list_folders))
        .route("/folders/{folder_id}", delete(handlers::delete_folder))
}
