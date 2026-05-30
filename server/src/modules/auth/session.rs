use axum::http::HeaderMap;
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::response::Response;
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::models::Session;
use crate::entities;

pub const SESSION_COOKIE_NAME: &str = "elab_session";

pub async fn create_session(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    ttl_seconds: i64,
) -> Result<Session, sea_orm::DbErr> {
    let id = format!("sess_{}", Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();
    let expires_at = now + ttl_seconds;

    let active = entities::sessions::ActiveModel {
        id: Set(id),
        user_id: Set(user_id.to_string()),
        created_at: Set(now),
        expires_at: Set(expires_at),
    };
    let model = active.insert(db).await?;
    Ok(Session::from(model))
}

pub async fn get_session(
    db: &sea_orm::DatabaseConnection,
    session_id: &str,
) -> Result<Option<Session>, sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    let model = entities::sessions::Entity::find()
        .filter(entities::sessions::Column::Id.eq(session_id))
        .filter(entities::sessions::Column::ExpiresAt.gt(now))
        .one(db)
        .await?;
    Ok(model.map(Session::from))
}

pub async fn delete_session(
    db: &sea_orm::DatabaseConnection,
    session_id: &str,
) -> Result<(), sea_orm::DbErr> {
    entities::sessions::Entity::delete_by_id(session_id.to_string())
        .exec(db)
        .await?;
    Ok(())
}

pub fn extract_session_id(headers: &HeaderMap) -> Option<String> {
    headers
        .get(COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|cookie| {
            let parts: Vec<&str> = cookie.trim().splitn(2, '=').collect();
            if parts.len() == 2 && parts[0] == SESSION_COOKIE_NAME {
                Some(parts[1].to_string())
            } else {
                None
            }
        })
}

pub fn build_session_cookie(session_id: &str, ttl_seconds: i64, secure: bool) -> String {
    let secure_attr = if secure { " Secure;" } else { "" };
    format!(
        "{}={}; HttpOnly;{} SameSite=Lax; Path=/; Max-Age={}",
        SESSION_COOKIE_NAME, session_id, secure_attr, ttl_seconds
    )
}

pub fn build_logout_cookie(secure: bool) -> String {
    let secure_attr = if secure { " Secure;" } else { "" };
    format!(
        "{}=; HttpOnly;{} SameSite=Lax; Path=/; Max-Age=0",
        SESSION_COOKIE_NAME, secure_attr
    )
}

pub fn set_session_cookie(response: &mut Response, cookie_value: &str) {
    response.headers_mut().insert(
        SET_COOKIE,
        cookie_value.parse().expect("invalid cookie value"),
    );
}
