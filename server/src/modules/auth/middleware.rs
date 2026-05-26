use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use sea_orm::ColumnTrait;
use sea_orm::EntityTrait;
use sea_orm::QueryFilter;

use crate::entities;
use crate::error::AppError;
use crate::state::AppState;
use super::models::User;
use super::session;

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user: User,
    pub session_id: String,
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let headers = parts.headers.clone();

        let session_id = session::extract_session_id(&headers)
            .ok_or(AppError::Unauthorized)?;

        let sess = session::get_session(&state.db, &session_id)
            .await
            .map_err(|e| AppError::Internal(e.into()))?
            .ok_or(AppError::Unauthorized)?;

        let user_model = entities::users::Entity::find()
            .filter(entities::users::Column::Id.eq(&sess.user_id))
            .one(&state.db)
            .await
            .map_err(|e| AppError::Internal(e.into()))?
            .ok_or(AppError::Unauthorized)?;

        Ok(AuthUser {
            user: User::from(user_model),
            session_id,
        })
    }
}
