use axum::extract::{Path as AxumPath, Query, State};
use axum::response::Response;
use sea_orm::sea_query::OnConflict;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
};
use uuid::Uuid;

use crate::entities;
use crate::error::{ApiResponse, AppError, AppResult};
use crate::modules::auth::middleware::AuthUser;
use crate::state::AppState;

use super::models::*;

pub async fn get_toc(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let chapters = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&novel_id))
        .order_by_asc(entities::chapters::Column::NovelIndex)
        .all(&state.db)
        .await?;

    let items: Vec<TocItem> = chapters
        .into_iter()
        .map(|c| TocItem {
            novel_index: c.novel_index,
            title: c.title,
            source_text_scalar_count: c.source_text_scalar_count,
        })
        .collect();

    let total = items.len() as i64;

    Ok(ApiResponse::success_with(TocResponse { items, total }))
}

pub async fn get_chapter(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    Query(query): Query<ChapterQuery>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let novel_index = query.novel_index.unwrap_or(0);

    let chapter = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&novel_id))
        .filter(entities::chapters::Column::NovelIndex.eq(novel_index))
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
        novel_index: chapter.novel_index,
        title: chapter.title,
        source_text: chapter.source_text,
        source_text_scalar_count: chapter_scalar_count,
        total_chapters: total,
    }))
}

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
            chapter_index: p.chapter_idx,
            scroll_y: p.scroll_y,
            updated_at: Some(p.updated_at),
        })),
        None => Ok(ApiResponse::success_with(ProgressResponse {
            novel_id,
            chapter_index: 0,
            scroll_y: 0,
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
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let now = chrono::Utc::now().timestamp();

    let progress = entities::reading_progress::ActiveModel {
        id: Set(format!("rp_{}", Uuid::now_v7())),
        user_id: Set(auth_user.user.id.clone()),
        novel_id: Set(novel_id.clone()),
        chapter_idx: Set(req.chapter_index),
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

    // Trigger prefetch for next chapters
    {
        let db = state.db.clone();
        let user_id = auth_user.user.id.clone();
        let nid = novel_id;
        let current_chapter_index = req.chapter_index;
        let window = state.config.prefetch_window_size;

        tokio::spawn(async move {
            if let Err(e) = trigger_prefetch(&db, &user_id, &nid, current_chapter_index, window).await {
                tracing::warn!("prefetch trigger failed: {:?}", e);
            }
        });
    }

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

async fn trigger_prefetch(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
    current_chapter_index: i64,
    window: i32,
) -> Result<(), AppError> {
    use sea_orm::ActiveModelTrait;

    // Check for existing queued/running job
    let existing = entities::translation_jobs::Entity::find()
        .filter(entities::translation_jobs::Column::UserId.eq(user_id))
        .filter(entities::translation_jobs::Column::NovelId.eq(novel_id))
        .filter(
            Condition::any()
                .add(entities::translation_jobs::Column::Status.eq("queued"))
                .add(entities::translation_jobs::Column::Status.eq("running"))
                .add(entities::translation_jobs::Column::Status.eq("retrying")),
        )
        .one(db)
        .await?;

    if existing.is_some() {
        return Ok(());
    }

    // Resolve chapter range to IDs
    let start = current_chapter_index + 1;
    let end = current_chapter_index + window as i64;
    let chapters = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(novel_id))
        .filter(entities::chapters::Column::NovelIndex.gte(start))
        .filter(entities::chapters::Column::NovelIndex.lte(end))
        .order_by_asc(entities::chapters::Column::NovelIndex)
        .all(db)
        .await?;

    let target_ids: Vec<String> = chapters.into_iter().map(|c| c.id).collect();
    if target_ids.is_empty() {
        return Ok(());
    }

    let now = chrono::Utc::now().timestamp();
    let job = entities::translation_jobs::ActiveModel {
        id: Set(format!("tj_{}", Uuid::new_v4())),
        user_id: Set(user_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        status: Set("queued".to_string()),
        retry_count: Set(0),
        max_retries: Set(3),
        last_error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        job_kind: Set("prefetch_chapters".to_string()),
        workset_json: Set(serde_json::to_string(&target_ids).unwrap()),
        attempt_total: Set(target_ids.len() as i64),
        attempt_done: Set(0),
        last_error_code: Set(None),
    };
    job.insert(db).await?;

    Ok(())
}
