use axum::Router;
use axum::routing::{get, post};

use super::handlers;
use crate::state::AppState;

pub fn auth_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/auth/register/send-code",
            post(handlers::register_send_code),
        )
        .route("/auth/register", post(handlers::register))
        .route("/auth/login", post(handlers::login))
        .route("/auth/logout", post(handlers::logout))
        .route("/auth/session", get(handlers::get_session_info))
        .route("/auth/public-config", get(handlers::get_public_config))
}
