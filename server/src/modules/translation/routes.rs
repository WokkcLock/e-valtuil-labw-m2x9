use axum::routing::{get, post, put};
use axum::Router;

use crate::state::AppState;
use super::handlers;

pub fn translation_routes() -> Router<AppState> {
    Router::new()
        .route("/translation/instant", post(handlers::instant_translate))
        .route("/translation/prefetch", post(handlers::prefetch_translate))
        .route("/translation/retranslate", post(handlers::retranslate))
        .route("/translation/jobs/{job_id}", get(handlers::get_job_status))
        .route("/translation/glossary", get(handlers::list_glossary).post(handlers::create_glossary))
        .route("/translation/glossary/{entry_id}", put(handlers::update_glossary).delete(handlers::delete_glossary))
}
