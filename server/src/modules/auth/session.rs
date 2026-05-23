use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::HeaderMap;
use axum::response::Response;
use sqlx::SqlitePool;
use uuid::Uuid;

use super::models::Session;

pub const SESSION_COOKIE_NAME: &str = "elab_session";

pub async fn create_session(
    pool: &SqlitePool,
    user_id: &str,
    ttl_seconds: i64,
) -> Result<Session, sqlx::Error> {
    let id = format!("sess_{}", Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();
    let expires_at = now + ttl_seconds;

    sqlx::query_as::<_, Session>(
        "INSERT INTO sessions (id, user_id, created_at, expires_at)
         VALUES (?, ?, ?, ?)
         RETURNING *",
    )
    .bind(&id)
    .bind(user_id)
    .bind(now)
    .bind(expires_at)
    .fetch_one(pool)
    .await
}

pub async fn get_session(
    pool: &SqlitePool,
    session_id: &str,
) -> Result<Option<Session>, sqlx::Error> {
    let now = chrono::Utc::now().timestamp();
    let session = sqlx::query_as::<_, Session>(
        "SELECT * FROM sessions WHERE id = ? AND expires_at > ?",
    )
    .bind(session_id)
    .bind(now)
    .fetch_optional(pool)
    .await?;
    Ok(session)
}

pub async fn delete_session(pool: &SqlitePool, session_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(session_id)
        .execute(pool)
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
