use axum::extract::{Path as AxumPath, Query, State};
use axum::response::Response;
use sea_orm::{ActiveValue::Set, ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder};
use sea_orm::sea_query::OnConflict;
use uuid::Uuid;

use crate::entities;
use crate::error::{AppError, AppResult, ApiResponse};
use crate::modules::auth::middleware::AuthUser;
use crate::state::AppState;

use super::models::*;

pub async fn get_toc(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let chapters = entities::chapters_or_pages::Entity::find()
        .filter(entities::chapters_or_pages::Column::NovelId.eq(&novel_id))
        .order_by_asc(entities::chapters_or_pages::Column::Idx)
        .all(&state.db)
        .await?;

    let items: Vec<TocItem> = chapters
        .into_iter()
        .map(|c| TocItem {
            idx: c.idx,
            title: c.title,
            char_count: c.char_count,
        })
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
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let idx = query.idx.unwrap_or(0);

    let chapter = entities::chapters_or_pages::Entity::find()
        .filter(entities::chapters_or_pages::Column::NovelId.eq(&novel_id))
        .filter(entities::chapters_or_pages::Column::Idx.eq(idx))
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("segment_not_found".into()))?;

    let total = entities::chapters_or_pages::Entity::find()
        .filter(entities::chapters_or_pages::Column::NovelId.eq(&novel_id))
        .count(&state.db)
        .await? as i64;

    Ok(ApiResponse::success_with(SegmentResponse {
        id: chapter.id,
        idx: chapter.idx,
        title: chapter.title,
        source_text: chapter.source_text,
        char_count: chapter.char_count,
        total_segments: total,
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
            chapter_or_page_idx: p.chapter_or_page_idx,
            offset_in_segment: p.offset_in_segment,
            updated_at: Some(p.updated_at),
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
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let now = chrono::Utc::now().timestamp();

    let progress = entities::reading_progress::ActiveModel {
        id: Set(format!("rp_{}", Uuid::now_v7())),
        user_id: Set(auth_user.user.id.clone()),
        novel_id: Set(novel_id.clone()),
        chapter_or_page_idx: Set(req.chapter_or_page_idx),
        offset_in_segment: Set(req.offset_in_segment),
        updated_at: Set(now),
    };
    entities::reading_progress::Entity::insert(progress)
        .on_conflict(
            OnConflict::columns([
                entities::reading_progress::Column::UserId,
                entities::reading_progress::Column::NovelId,
            ])
            .update_columns([
                entities::reading_progress::Column::ChapterOrPageIdx,
                entities::reading_progress::Column::OffsetInSegment,
                entities::reading_progress::Column::UpdatedAt,
            ])
            .to_owned()
        )
        .exec(&state.db)
        .await?;

    // Trigger prefetch for next chapters
    {
        let db = state.db.clone();
        let user_id = auth_user.user.id.clone();
        let nid = novel_id;
        let current_idx = req.chapter_or_page_idx;
        let window = state.config.prefetch_window_size;

        tokio::spawn(async move {
            if let Err(e) = trigger_prefetch(&db, &user_id, &nid, current_idx, window).await {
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
    current_idx: i64,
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
        return Ok(()); // Already has active job
    }

    let now = chrono::Utc::now().timestamp();
    let job = entities::translation_jobs::ActiveModel {
        id: Set(format!("tj_{}", Uuid::new_v4())),
        user_id: Set(user_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        start_idx: Set(current_idx + 1),
        end_idx: Set(current_idx + window as i64),
        batch_chars: Set(0), // section-based, not used
        concurrency: Set(1),
        status: Set("queued".to_string()),
        progress: Set(0.0),
        retry_count: Set(0),
        max_retries: Set(3),
        error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    };
    job.insert(db).await?;

    Ok(())
}
