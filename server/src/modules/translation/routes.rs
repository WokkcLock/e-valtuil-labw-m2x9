use axum::Router;
use axum::routing::{get, post, put};

use super::handlers;
use crate::state::AppState;

pub fn translation_routes() -> Router<AppState> {
    Router::new()
        .route("/translation/prefetch", post(handlers::prefetch_translate))
        .route("/translation/retranslate", post(handlers::retranslate))
        .route("/translation/jobs/{job_id}", get(handlers::get_job_status))
        .route(
            "/translation/glossary",
            get(handlers::list_glossary).post(handlers::create_glossary),
        )
        .route(
            "/translation/glossary/{entry_id}",
            put(handlers::update_glossary).delete(handlers::delete_glossary),
        )
        .route(
            "/translation/chapter/{chapter_id}",
            get(handlers::get_chapter_translation),
        )
        .route(
            "/translation/sections/status",
            post(handlers::batch_sections_status),
        )
        .route("/translation/stale-sections", get(handlers::stale_sections))
        .route("/translation/events", get(handlers::translation_events))
        .route(
            "/novels/{novel_id}/language",
            get(handlers::get_novel_language).put(handlers::update_novel_language),
        )
        .route(
            "/novels/{novel_id}/detect-language",
            post(handlers::detect_novel_language),
        )
        .route(
            "/novels/{novel_id}/chapters/{chapter_id}/sections",
            get(handlers::get_sections),
        )
}
