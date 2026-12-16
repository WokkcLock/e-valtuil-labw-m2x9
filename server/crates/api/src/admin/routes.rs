//! 账户管理路由：/api/v1/admin/users*。

use axum::Router;
use axum::routing::{get, post};

use super::handlers;
use crate::state::AppState;

pub fn admin_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/admin/users",
            get(handlers::list_users).post(handlers::create_user),
        )
        .route("/admin/users/{id}/password", post(handlers::reset_password))
}
