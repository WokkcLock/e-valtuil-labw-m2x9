use axum::extract::{Path as AxumPath, Query, State};
use axum::response::Response;
use uuid::Uuid;

use crate::error::{AppError, AppResult, ApiResponse};
use crate::modules::auth::middleware::AuthUser;
use crate::state::AppState;
use crate::modules::novel::models::Novel;

use super::models::*;

pub async fn get_toc(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

    let items: Vec<TocItem> = sqlx::query_as::<_, (i64, Option<String>, i64)>(
        "SELECT idx, title, char_count FROM chapters_or_pages
         WHERE novel_id = ? ORDER BY idx",
    )
    .bind(&novel_id)
    .fetch_all(&state.pool)
    .await?
    .into_iter()
    .map(|(idx, title, char_count)| TocItem { idx, title, char_count })
    .collect();

    let total = items.len() as i64;

    Ok(ApiResponse::success_with(TocResponse { items, total }))
}

pub async fn get_segment(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    Query(query): Query<SegmentQuery>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

    let idx = query.idx.unwrap_or(0);

    let row = sqlx::query_as::<_, (String, i64, Option<String>, String, i64)>(
        "SELECT id, idx, title, source_text, char_count
         FROM chapters_or_pages WHERE novel_id = ? AND idx = ?",
    )
    .bind(&novel_id)
    .bind(idx)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("segment_not_found".into()))?;

    let (id, seg_idx, title, source_text, char_count) = row;

    let total: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM chapters_or_pages WHERE novel_id = ?",
    )
    .bind(&novel_id)
    .fetch_one(&state.pool)
    .await?;

    Ok(ApiResponse::success_with(SegmentResponse {
        id,
        idx: seg_idx,
        title,
        source_text,
        char_count,
        total_segments: total.0,
    }))
}

pub async fn get_progress(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

    let progress = sqlx::query_as::<_, (i64, i64, Option<i64>)>(
        "SELECT chapter_or_page_idx, offset_in_segment, updated_at
         FROM reading_progress WHERE user_id = ? AND novel_id = ?",
    )
    .bind(&auth_user.user.id)
    .bind(&novel_id)
    .fetch_optional(&state.pool)
    .await?;

    match progress {
        Some((ch_idx, offset, updated_at)) => Ok(ApiResponse::success_with(ProgressResponse {
            novel_id,
            chapter_or_page_idx: ch_idx,
            offset_in_segment: offset,
            updated_at,
        })),
        None => Ok(ApiResponse::success_with(ProgressResponse {
            novel_id,
            chapter_or_page_idx: 0,
            offset_in_segment: 0,
            updated_at: None,
        })),
    }
}

pub async fn update_progress(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    axum::Json(req): axum::Json<UpdateProgressRequest>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

    let now = chrono::Utc::now().timestamp();

    sqlx::query(
        "INSERT INTO reading_progress (id, user_id, novel_id, chapter_or_page_idx, offset_in_segment, updated_at)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id, novel_id) DO UPDATE SET
            chapter_or_page_idx = excluded.chapter_or_page_idx,
            offset_in_segment = excluded.offset_in_segment,
            updated_at = excluded.updated_at",
    )
    .bind(format!("rp_{}", Uuid::now_v7()))
    .bind(&auth_user.user.id)
    .bind(&novel_id)
    .bind(req.chapter_or_page_idx)
    .bind(req.offset_in_segment)
    .bind(now)
    .execute(&state.pool)
    .await?;

    Ok(ApiResponse::success())
}

async fn fetch_user_novel(
    pool: &sqlx::SqlitePool,
    user_id: &str,
    novel_id: &str,
) -> AppResult<Novel> {
    sqlx::query_as::<_, Novel>("SELECT * FROM novels WHERE id = ? AND user_id = ?")
        .bind(novel_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))
}
