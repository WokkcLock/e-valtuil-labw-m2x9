use axum::extract::{Path as AxumPath, Query, State};
use axum::response::Response;
use sea_orm::sea_query::OnConflict;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect,
};

use crate::entities;
use crate::error::{ApiResponse, AppError, AppResult};
use crate::modules::auth::middleware::AuthUser;
use crate::state::AppState;

use super::models::*;

#[utoipa::path(
    get,
    summary = "章节目录",
    path = "/api/v1/novels/{novel_id}/toc",
    params(("novel_id" = String, Path, description = "小说 ID")),
    responses((status = 200, description = "章节目录（按 chapter_idx 升序）", body = TocResponse)),
    tag = "阅读",
    security(("session" = [])),
)]
pub async fn get_toc(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let chapters = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&novel_id))
        .order_by_asc(entities::chapters::Column::ChapterIdx)
        .all(&state.db)
        .await?;

    let items: Vec<TocItem> = chapters
        .into_iter()
        .map(|c| TocItem {
            chapter_idx: c.chapter_idx,
            title: c.title,
            source_text_scalar_count: c.source_text_scalar_count,
        })
        .collect();

    let total = items.len() as i64;

    Ok(ApiResponse::success_with(TocResponse { items, total }))
}

#[utoipa::path(
    get,
    summary = "获取章节内容",
    path = "/api/v1/novels/{novel_id}/chapters",
    params(
        ("novel_id" = String, Path, description = "小说 ID"),
        ChapterQuery,
    ),
    responses((status = 200, description = "章节正文（含总章节数）", body = ChapterResponse)),
    tag = "阅读",
    security(("session" = [])),
)]
pub async fn get_chapter(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    Query(query): Query<ChapterQuery>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let chapter_idx = query.chapter_idx.unwrap_or(0);

    let chapter = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&novel_id))
        .filter(entities::chapters::Column::ChapterIdx.eq(chapter_idx))
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("chapter_not_found".into()))?;

    let total = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&novel_id))
        .count(&state.db)
        .await? as i64;
    let chapter_scalar_count = chapter.source_text_scalar_count;

    Ok(ApiResponse::success_with(ChapterResponse {
        id: chapter.id,
        chapter_idx: chapter.chapter_idx,
        title: chapter.title,
        source_text: chapter.source_text,
        source_text_scalar_count: chapter_scalar_count,
        total_chapters: total,
    }))
}

#[utoipa::path(
    get,
    summary = "获取阅读进度",
    path = "/api/v1/novels/{novel_id}/progress",
    params(("novel_id" = String, Path, description = "小说 ID")),
    responses((status = 200, description = "当前用户在该小说的阅读进度（无记录返回默认值）", body = ProgressResponse)),
    tag = "阅读",
    security(("session" = [])),
)]
pub async fn get_progress(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let progress = entities::reading_progress::Entity::find()
        .filter(entities::reading_progress::Column::UserId.eq(&auth_user.user.id))
        .filter(entities::reading_progress::Column::NovelId.eq(&novel_id))
        .one(&state.db)
        .await?;

    match progress {
        Some(p) => Ok(ApiResponse::success_with(ProgressResponse {
            novel_id,
            section_idx: p.chapter_idx,
            scroll_y: p.scroll_y,
            updated_at: Some(p.updated_at),
        })),
        None => Ok(ApiResponse::success_with(ProgressResponse {
            novel_id,
            section_idx: 0,
            scroll_y: 0,
            updated_at: None,
        })),
    }
}

#[utoipa::path(
    put,
    summary = "上报阅读进度",
    path = "/api/v1/novels/{novel_id}/progress",
    params(("novel_id" = String, Path, description = "小说 ID")),
    request_body = UpdateProgressRequest,
    responses((status = 200, description = "进度已更新（upsert）", body = serde_json::Value)),
    tag = "阅读",
    security(("session" = [])),
)]
pub async fn update_progress(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    axum::Json(req): axum::Json<UpdateProgressRequest>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;
    let previous_progress = entities::reading_progress::Entity::find()
        .filter(entities::reading_progress::Column::UserId.eq(&auth_user.user.id))
        .filter(entities::reading_progress::Column::NovelId.eq(&novel_id))
        .one(&state.db)
        .await?;
    let chapter_changed = previous_progress
        .as_ref()
        .map(|progress| progress.chapter_idx != req.section_idx)
        .unwrap_or(true);

    let now = chrono::Utc::now().timestamp();

    let progress = entities::reading_progress::ActiveModel {
        id: Set(crate::utils::uuid::new_reading_progress_id()),
        user_id: Set(auth_user.user.id.clone()),
        novel_id: Set(novel_id.clone()),
        chapter_idx: Set(req.section_idx),
        scroll_y: Set(req.scroll_y),
        updated_at: Set(now),
    };
    entities::reading_progress::Entity::insert(progress)
        .on_conflict(
            OnConflict::columns([
                entities::reading_progress::Column::UserId,
                entities::reading_progress::Column::NovelId,
            ])
            .update_columns([
                entities::reading_progress::Column::ChapterIdx,
                entities::reading_progress::Column::ScrollY,
                entities::reading_progress::Column::UpdatedAt,
            ])
            .to_owned(),
        )
        .exec(&state.db)
        .await?;

    Ok(ApiResponse::success())
}

async fn fetch_user_novel(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
) -> AppResult<crate::modules::novel::models::Novel> {
    entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(novel_id))
        .filter(entities::novels::Column::UserId.eq(user_id))
        .one(db)
        .await?
        .map(crate::modules::novel::models::Novel::from)
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))
}

